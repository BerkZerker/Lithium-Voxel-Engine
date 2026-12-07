//! The light pages' shared buffers and their sample queue
//! (`cache.wgsl`): the GPU buffers, the per-frame parameters,
//! the changed-brick set that reopens page entries (`changed`), the RAM
//! store of pages that left the window (`park`) and the pool's fill
//! readback (`fill`). The pages themselves are `passes::light_pages`;
//! their samples are traced by the lighting pass's `cache_update` entry
//! ([`LightingPass::record_cache_update`]) and the emissive pass's
//! `cache_emissive`. Every user binds the buffers at group 2 bindings
//! 48, 49 and 53 ([`RadianceCache::layout_entries`]).
//!
//! The name is kept from the voxel-face radiance cache these buffers
//! once held; indirect lighting uses the baked sky and per-face light
//! pages.
//!
//! [`LightingPass::record_cache_update`]: crate::passes::lighting::LightingPass::record_cache_update

mod bricks;
mod buffers;
mod changed;
mod fill;
mod pages;
mod park;
mod readback;

use bytemuck::{Pod, Zeroable};
use glam::IVec3;

use crate::passes::light_pages::{
    ARGS_RESOLVE, LightLayout, LightParams, LightPipelines, MAX_REFRESH,
};
use crate::passes::lighting::LightingPass;
use crate::passes::storage_entry;
use crate::settings::RenderSettings;
use crate::shader::{ShaderError, ShaderLoader};
use buffers::CacheBuffers;
pub use changed::DIRTY_SET_SIZE;
use changed::DirtySet;
pub(crate) use changed::pcg_hash;
pub use fill::LightFill;
pub use park::ParkStats;

/// `CacheParams::flags`: the light pages run (`light_pages.wgsl`).
pub const CACHE_FLAG_PAGES: u32 = 16;

/// Queue items at most: the light pages' refresh items.
const QUEUE_ITEMS: u32 = MAX_REFRESH;
/// Words of the work region before the queue (word 0: its length).
const QUEUE_BASE: u32 = 4;

/// Per-frame parameters.
///
/// WGSL twin: `CacheParams` in `cache.wgsl`.
#[repr(C)]
#[derive(Clone, Copy, Debug, Pod, Zeroable, PartialEq)]
pub struct CacheParams {
    /// [`CACHE_FLAG_PAGES`] or 0.
    pub flags: u32,
    /// Bricks in the changed-brick set this frame (0: none).
    pub dirty_count: u32,
    /// [`DIRTY_SET_SIZE`] - 1.
    pub dirty_mask: u32,
    /// Word of the queue in the work region.
    pub queue_base: u32,
    /// Word buffer region of the work words (queue length, queue).
    pub work_base: u32,
    /// Word buffer region of the pending samples (four words each).
    pub pending_base: u32,
    /// Word buffer region of the changed-brick set (four words each).
    pub dirty_base: u32,
    /// The light pages' regions, capacities and budgets (all zero while
    /// they are off; `passes::light_pages`).
    pub light: LightParams,
}

const _: () = assert!(size_of::<CacheParams>() == 144);

/// Regions of the word buffer (in words): the work region (queue length and
/// queue) from 0, pending samples, the changed-brick set, the changed list,
/// and the total; the light pages' regions follow.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct WordLayout {
    pending: u32,
    dirty: u32,
    changed: u32,
    end: u32,
}

/// Changed bricks listed for the light pages' reach tests a frame (after
/// the changed-brick set, four words each: brick xyz, level; WGSL reads
/// it at `dirty_base + 4 * CACHE_DIRTY_SET_SIZE`). More in one frame keep
/// the first ones (the changed list's order, so the same every run).
pub const CHANGED_LIST: usize = 256;

const fn word_layout() -> WordLayout {
    let pending = QUEUE_BASE + QUEUE_ITEMS;
    let dirty = pending + 4 * QUEUE_ITEMS;
    WordLayout {
        pending,
        dirty,
        changed: dirty + 4 * DIRTY_SET_SIZE as u32,
        end: dirty + 4 * (DIRTY_SET_SIZE + CHANGED_LIST) as u32,
    }
}

/// The light pages' buffers, parameters and upkeep passes.
pub struct RadianceCache {
    buffers: CacheBuffers,
    /// The light pages' passes, their regions while allocated, and whether
    /// they run this frame and ran last frame.
    light_pipelines: LightPipelines,
    light: Option<LightLayout>,
    /// The regions the settings asked for last (`light` is `None` when they
    /// did not fit in GPU memory).
    light_wanted: Option<LightLayout>,
    /// Those regions did not fit in GPU memory: the pages are off.
    light_failed: bool,
    light_on: bool,
    light_was_on: bool,
    /// This frame's light page event: the emitter list changed through
    /// changed bricks.
    emit_changed: bool,
    /// Frames with changed bricks, and with emitter changes, so far (the
    /// RAM store's stamps).
    edit_frames: u32,
    emit_frames: u32,
    /// The RAM store (`cache/park.rs`).
    park: park::ParkIo,
    fill: fill::FillIo,
    /// Scratch for this frame's changed-brick list (`CHANGED_LIST`).
    changed_list: Vec<[i32; 4]>,
    dirty_set: DirtySet,
    layout: wgpu::BindGroupLayout,
    group: wgpu::BindGroup,
    args_layout: wgpu::BindGroupLayout,
    args_group: wgpu::BindGroup,
    last: CacheParams,
    /// Drop every page before this frame's lighting (a history reset, too
    /// many changes, the pages switched back on).
    clear_pending: bool,
    was_enabled: bool,
}

impl std::fmt::Debug for RadianceCache {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("RadianceCache")
            .field("params", &self.last)
            .finish_non_exhaustive()
    }
}

impl RadianceCache {
    /// Group 2 layout entries of every user, bindings 48, 49 and 53; WGSL
    /// twin: the bindings in `cache.wgsl`.
    pub fn layout_entries() -> [wgpu::BindGroupLayoutEntry; 3] {
        [
            storage_entry(48, false, 4),
            storage_entry(49, false, 16),
            wgpu::BindGroupLayoutEntry {
                binding: 53,
                visibility: wgpu::ShaderStages::COMPUTE,
                ty: wgpu::BindingType::Buffer {
                    ty: wgpu::BufferBindingType::Uniform,
                    has_dynamic_offset: false,
                    min_binding_size: wgpu::BufferSize::new(size_of::<CacheParams>() as u64),
                },
                count: None,
            },
        ]
    }

    /// The emitter list changed this frame through changed bricks (a torch
    /// placed or removed): the light pages reopen the light of the entries
    /// within `light_pages::EMITTER_REACH_M` of them.
    pub fn note_light_change(&mut self) {
        self.emit_changed = true;
    }

    /// Whether the light pages run this frame (set by
    /// [`RadianceCache::prepare`]).
    pub fn light_on(&self) -> bool {
        self.light_on
    }

    /// The indirect dispatch arguments of the queued samples (64 samples
    /// per workgroup), for passes that add to them after `cache_update`.
    pub fn dispatch_args(&self) -> &wgpu::Buffer {
        &self.buffers.args
    }

    /// The bind group entries matching [`RadianceCache::layout_entries`].
    pub fn bind_entries(&self) -> [wgpu::BindGroupEntry<'_>; 3] {
        self.buffers.bind_entries()
    }

    fn build(
        device: &wgpu::Device,
        loader: &ShaderLoader,
        world: &wgpu::BindGroupLayout,
        frame: &wgpu::BindGroupLayout,
        layout: &wgpu::BindGroupLayout,
        args: &wgpu::BindGroupLayout,
    ) -> Result<LightPipelines, ShaderError> {
        LightPipelines::new(
            device,
            loader,
            &[Some(world), Some(frame), Some(layout), Some(args)],
        )
    }

    /// Create the buffers (cleared before the first frame) and the upkeep
    /// passes.
    pub fn new(
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        loader: &ShaderLoader,
        world: &wgpu::BindGroupLayout,
        frame: &wgpu::BindGroupLayout,
    ) -> Result<Self, ShaderError> {
        let buffers = CacheBuffers::new(device, None);
        let dirty_set = DirtySet::new();
        queue.write_buffer(
            &buffers.words,
            word_layout().dirty as u64 * 4,
            bytemuck::cast_slice(&dirty_set.slots),
        );
        let layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("cache"),
            entries: &Self::layout_entries(),
        });
        let args_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("cache args"),
            entries: &[storage_entry(0, false, 16)],
        });
        let light_pipelines = Self::build(device, loader, world, frame, &layout, &args_layout)?;
        let group = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("cache"),
            layout: &layout,
            entries: &buffers.bind_entries(),
        });
        let args_group = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("cache args"),
            layout: &args_layout,
            entries: &[wgpu::BindGroupEntry {
                binding: 0,
                resource: buffers.args.as_entire_binding(),
            }],
        });
        Ok(Self {
            buffers,
            light_pipelines,
            light: None,
            light_wanted: None,
            light_failed: false,
            light_on: false,
            light_was_on: false,
            edit_frames: 0,
            emit_frames: 0,
            park: park::ParkIo::new(device),
            fill: fill::FillIo::new(device),
            emit_changed: false,
            dirty_set,
            changed_list: Vec::with_capacity(CHANGED_LIST),
            layout,
            group,
            args_layout,
            args_group,
            last: CacheParams::zeroed(),
            clear_pending: true,
            was_enabled: false,
        })
    }

    /// Recompile; on error the old pipelines stay.
    pub fn rebuild(
        &mut self,
        device: &wgpu::Device,
        loader: &ShaderLoader,
        world: &wgpu::BindGroupLayout,
        frame: &wgpu::BindGroupLayout,
    ) -> Result<(), ShaderError> {
        self.light_pipelines = Self::build(
            device,
            loader,
            world,
            frame,
            &self.layout,
            &self.args_layout,
        )?;
        Ok(())
    }

    /// Set this frame's parameters from `settings` (on with `light_pages`
    /// and `gi`), the bricks that changed since the last frame (`complete`
    /// false: more than could be listed) and whether everything must go
    /// (`reset`: a history reset, e.g. a loaded save). Returns whether the
    /// pages run this frame.
    pub fn prepare(
        &mut self,
        queue: &wgpu::Queue,
        settings: &RenderSettings,
        changed: &[(u8, IVec3)],
        complete: bool,
        reset: bool,
    ) -> bool {
        let enabled = settings.light_pages && settings.gi;
        let mut dirty_count = 0;
        let mut changed_listed = 0u32;
        // The light pages run once their regions exist
        // (RadianceCache::ensure_light); switching them on starts from an
        // empty pool.
        self.light_on = enabled && self.light.is_some();
        self.light_was_on = self.light_on;
        if enabled {
            // Changes made while the pages were off were not recorded.
            self.clear_pending |= reset || !complete || !self.was_enabled;
            if !self.clear_pending && !changed.is_empty() {
                if self.dirty_set.fill(changed) {
                    dirty_count = self.dirty_set.count;
                    queue.write_buffer(
                        &self.buffers.words,
                        word_layout().dirty as u64 * 4,
                        bytemuck::cast_slice(&self.dirty_set.slots),
                    );
                    if self.light_on {
                        self.changed_list.clear();
                        self.changed_list.extend(
                            changed
                                .iter()
                                .take(CHANGED_LIST)
                                .map(|&(l, b)| [b.x, b.y, b.z, l as i32]),
                        );
                        changed_listed = self.changed_list.len() as u32;
                        queue.write_buffer(
                            &self.buffers.words,
                            word_layout().changed as u64 * 4,
                            bytemuck::cast_slice(&self.changed_list),
                        );
                    }
                } else {
                    self.clear_pending = true;
                }
            }
        }
        self.was_enabled = enabled;
        let p = CacheParams {
            flags: if self.light_on { CACHE_FLAG_PAGES } else { 0 },
            dirty_count,
            dirty_mask: DIRTY_SET_SIZE as u32 - 1,
            queue_base: QUEUE_BASE,
            work_base: 0,
            pending_base: word_layout().pending,
            dirty_base: word_layout().dirty,
            light: match (&self.light, self.light_on) {
                (Some(l), true) => {
                    let mut lp = l.params();
                    lp.sway_near = settings.sway_shadow_near.max(0.0);
                    use crate::passes::light_pages as lpg;
                    lp.light_refresh = settings.light_refresh.min(lpg::MAX_REFRESH);
                    lp.page_flags |=
                        settings.light_samples.clamp(8, lpg::LIGHT_SAMPLES) << lpg::SAMPLES_SHIFT;
                    lp.page_flags |= changed_listed << lpg::CHANGED_SHIFT;
                    lp.page_flags |= lpg::bake_flags(settings);
                    if std::mem::take(&mut self.emit_changed) {
                        lp.page_flags |= lpg::FLAG_EMIT_CHANGED;
                        self.emit_frames += 1;
                    }
                    if !changed.is_empty() {
                        self.edit_frames += 1;
                    }
                    if settings.light_park_mb > 0 {
                        lp.page_flags |= lpg::FLAG_RESTORE;
                        if self.park.now() {
                            lp.page_flags |= lpg::FLAG_PARK;
                        }
                    }
                    lp
                }
                _ => LightParams::zeroed(),
            },
        };
        if p != self.last {
            queue.write_buffer(&self.buffers.params, 0, bytemuck::bytes_of(&p));
            self.last = p;
        }
        self.light_on
    }

    /// Drop every page if [`RadianceCache::prepare`] asked for it; record
    /// before anything reads them this frame.
    pub fn record_clear(&mut self, encoder: &mut wgpu::CommandEncoder) {
        if !std::mem::take(&mut self.clear_pending) {
            return;
        }
        // The work region; the changed-brick set stays.
        let b = &self.buffers;
        encoder.clear_buffer(&b.words, 0, Some(word_layout().pending as u64 * 4));
        if let Some(l) = &self.light {
            // Table entry words, chunk directories (requests, owners,
            // bitmap, brick words), requests, bitmaps, block and work
            // words, so a reset run starts as a new one; headers and
            // entries are written when a page is built.
            let from = l.tdir as u64 * 4;
            encoder.clear_buffer(&b.words, from, Some(l.words_end as u64 * 4 - from));
            // The upkeep's dispatches: nothing to resolve or queue yet.
            encoder.clear_buffer(&b.args, ARGS_RESOLVE, None);
        }
    }

    /// The light pages' start of the frame: free the pages of evicted,
    /// recycled and changed bricks before anything reads them, and reopen
    /// the entries this frame's events touch (groups 0 and 1 already set).
    /// Nothing while they are off.
    pub fn record_light_resolve(&self, pass: &mut wgpu::ComputePass<'_>) {
        if self.light.is_some() && self.light_on {
            pass.set_bind_group(2, &self.group, &[]);
            pass.set_bind_group(3, &self.args_group, &[]);
            self.light_pipelines
                .record_resolve(pass, &self.buffers.args);
        }
    }

    /// The frame's upkeep while the pages run, in three parts recorded
    /// into one pass or three (groups 0 and 1 already set): first build
    /// the pages the lighting asked for and queue the page entries due for
    /// a sample, which also writes the queue's indirect arguments.
    pub fn record_compact(&self, pass: &mut wgpu::ComputePass<'_>) {
        pass.set_bind_group(2, &self.group, &[]);
        pass.set_bind_group(3, &self.args_group, &[]);
        self.light_pipelines
            .record_build_and_queue(pass, &self.buffers.args);
    }

    /// The second part: trace the queued samples (`lighting`'s
    /// `cache_update` entry with the sky group `sky`; `variant` picks the
    /// object and translucent tracing variant, `passes::variant`);
    /// emitters add theirs after it (`EmissivePass::record_cache`).
    pub fn record_update(
        &self,
        pass: &mut wgpu::ComputePass<'_>,
        world: crate::passes::WorldGroups<'_>,
        lighting: &LightingPass,
        sky: &wgpu::BindGroup,
        variant: usize,
    ) {
        lighting.record_cache_update(pass, world, sky, variant, &self.buffers.args);
    }

    /// The last part: fold the samples into the page entries.
    pub fn record_apply(&self, pass: &mut wgpu::ComputePass<'_>) {
        pass.set_bind_group(2, &self.group, &[]);
        self.light_pipelines.record_apply(pass, &self.buffers.args);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn word_regions_are_ordered_and_disjoint() {
        let w = word_layout();
        assert_eq!(w.pending, QUEUE_BASE + QUEUE_ITEMS);
        assert_eq!(w.dirty - w.pending, 4 * QUEUE_ITEMS);
        assert_eq!(w.changed - w.dirty, 4 * DIRTY_SET_SIZE as u32);
        assert_eq!(w.end - w.changed, 4 * CHANGED_LIST as u32);
    }
}
