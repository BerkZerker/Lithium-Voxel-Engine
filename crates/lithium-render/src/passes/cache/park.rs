//! The light pages' RAM store, frame by frame (the store itself is
//! `passes::light_pages::park`): read back the pages the resolve parked,
//! keep them, forget what edits made stale, and upload the parked pages of
//! chunks that come back into a level's window to the restore table.

use std::collections::VecDeque;
use std::sync::atomic::{AtomicU8, Ordering};
use std::sync::{Arc, Mutex};

use glam::{IVec3, UVec3};
use lithium_core::work::{Priority, Task};

use super::RadianceCache;
use super::bricks::BrickBits;
use crate::passes::light_pages::park::{
    LightPark, PARK_EVERY, PARK_LAG, PARK_VEC4, PageKey, RECORD_HEAD_VEC4, RESTORE_SLOTS,
    RestoreTable, SlotPages, SlotWrite, Stamp, UPLOAD_VEC4_PER_FRAME, slot_pages,
};
use crate::settings::RenderSettings;

/// Work words of the park counters (WGSL twin: `LW_PARK_USED`,
/// `LW_PARK_PAGES`, `LW_RESTORED` in `light_work.wgsl`).
pub(super) const LW_PARK_USED: u32 = 21;
pub(super) const LW_RESTORED: usize = 23;

const FREE: u8 = 0;
const PENDING: u8 = 1;
const READY: u8 = 2;
/// Readback buffers: frame `f` copies into `f % SLOTS` and is read at
/// `f + PARK_LAG`.
const SLOTS: usize = PARK_LAG + 1;
/// Bytes before the records in a readback: the two counters, padded.
const HEAD_BYTES: u64 = 16;

struct Readback {
    buffer: wgpu::Buffer,
    state: Arc<AtomicU8>,
    /// The world when it was copied.
    stamp: Stamp,
    copied: bool,
    /// Its pages, built on the work pool from the moment the map lands.
    pages: Arc<Mutex<Option<Task<SlotPages>>>>,
}

impl Readback {
    /// Its pages: the pool's, waited for (or built here if no worker
    /// started them), else built now.
    fn take_pages(&mut self) -> SlotPages {
        let task = self.pages.lock().ok().and_then(|mut t| t.take());
        match task.map(Task::join) {
            Some(Ok(pages)) => pages,
            Some(Err(_)) => {
                log::warn!("light park readback: the worker panicked");
                Vec::new()
            }
            None => read_pages(&self.buffer, self.stamp),
        }
    }
}

/// The pages of a mapped readback, read straight from its mapped memory
/// (on a worker: the buffer is mapped until its readback frame unmaps it,
/// after this ended; wgpu guards the mapping, and the memory is a plain
/// host pointer on Vulkan and Metal alike).
fn read_pages(buffer: &wgpu::Buffer, stamp: Stamp) -> SlotPages {
    match buffer.slice(..).get_mapped_range() {
        Ok(view) => slot_pages(bytemuck::cast_slice(&view), stamp),
        Err(e) => {
            log::warn!("light park readback: {e}");
            Vec::new()
        }
    }
}

/// What the RAM store holds and did (for logs and the overlay).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ParkStats {
    /// Pages kept in RAM.
    pub pages: usize,
    /// Their bytes.
    pub bytes: u64,
    /// Pages read back this frame.
    pub parked: usize,
    /// Records in the GPU restore table.
    pub table: usize,
    /// Chunks waiting for their pages to be uploaded.
    pub waiting: usize,
}

/// The CPU side of the RAM store; see the module docs.
pub(super) struct ParkIo {
    store: LightPark,
    table: RestoreTable,
    readbacks: Vec<Readback>,
    frame: usize,
    /// Changed bricks of the last `SLOTS` frames (`None`: too many to
    /// list), applied to what is read back after them.
    recent: Vec<Option<Vec<(u8, IVec3)>>>,
    /// Each level's window (origin chunk, dims) last frame.
    windows: Vec<(IVec3, UVec3)>,
    /// Chunks back in their window whose parked pages wait for upload.
    waiting: VecDeque<(u8, IVec3)>,
    slot_writes: Vec<SlotWrite>,
    removed: Vec<PageKey>,
    /// The invalidation's changed bricks and neighbours, and the table's
    /// scratch keys.
    bits: BrickBits,
    scratch: Vec<PageKey>,
    /// The table's GPU region must be zeroed before anything is uploaded.
    clear_table: bool,
    on: bool,
    /// This frame parks (a level window moved, or every `PARK_EVERY`th).
    now: bool,
    stats: ParkStats,
}

impl ParkIo {
    pub(super) fn new(device: &wgpu::Device) -> Self {
        let readbacks = (0..SLOTS)
            .map(|_| Readback {
                buffer: device.create_buffer(&wgpu::BufferDescriptor {
                    label: Some("light park readback"),
                    size: HEAD_BYTES + PARK_VEC4 as u64 * 16,
                    usage: wgpu::BufferUsages::MAP_READ | wgpu::BufferUsages::COPY_DST,
                    mapped_at_creation: false,
                }),
                state: Arc::new(AtomicU8::new(FREE)),
                stamp: Stamp::default(),
                copied: false,
                pages: Arc::default(),
            })
            .collect();
        Self {
            store: LightPark::default(),
            table: RestoreTable::default(),
            readbacks,
            frame: 0,
            recent: vec![Some(Vec::new()); SLOTS],
            windows: Vec::new(),
            waiting: VecDeque::new(),
            slot_writes: Vec::new(),
            removed: Vec::new(),
            bits: BrickBits::default(),
            scratch: Vec::new(),
            clear_table: false,
            on: false,
            now: false,
            stats: ParkStats::default(),
        }
    }

    /// The GPU's regions were made again (zeroed): the table starts
    /// empty; the RAM store stays.
    pub(super) fn regions_reset(&mut self) {
        self.table.reset();
        self.waiting.clear();
        self.windows.clear();
    }

    /// Whether this frame parks.
    pub(super) fn now(&self) -> bool {
        self.now
    }

    pub(super) fn stats(&self) -> ParkStats {
        ParkStats {
            pages: self.store.len(),
            bytes: self.store.bytes(),
            table: self.table.len(),
            waiting: self.waiting.len(),
            ..self.stats
        }
    }
}

impl RadianceCache {
    /// Before [`RadianceCache::prepare`]: whether this frame parks (a
    /// level window moved, so its resolve frees the pages that left; or
    /// every [`PARK_EVERY`]th frame, for pool pressure), and the chunks
    /// that came back into the `levels`' windows.
    pub fn park_windows(&mut self, settings: &RenderSettings, levels: &[lithium_core::Level]) {
        let p = &mut self.park;
        p.now = false;
        if self.light.is_none() || settings.light_park_mb == 0 {
            return;
        }
        let mut moved = false;
        p.windows.resize(levels.len(), (IVec3::ZERO, UVec3::ZERO));
        for (i, level) in levels.iter().enumerate() {
            let (o, d) = p.windows[i];
            // The traced box: a simulation margin's chunks are never drawn,
            // so their pages park as if they had left.
            let (no, nd) = (level.trace_origin(), level.trace_dims());
            if (o, d) == (no, nd) {
                continue;
            }
            moved = true;
            p.windows[i] = (no, nd);
            if p.store.is_empty() || d == UVec3::ZERO {
                continue;
            }
            let inside = |c: IVec3| c.cmpge(o).all() && c.cmplt(o + d.as_ivec3()).all();
            for z in 0..nd.z as i32 {
                for y in 0..nd.y as i32 {
                    for x in 0..nd.x as i32 {
                        let c = no + IVec3::new(x, y, z);
                        if !inside(c) && p.store.chunk_pages(i as u8, c).next().is_some() {
                            p.waiting.push_back((i as u8, c));
                        }
                    }
                }
            }
        }
        p.now = moved || p.frame.is_multiple_of(PARK_EVERY);
    }

    /// The RAM store's part of the frame, after [`RadianceCache::prepare`]
    /// and before encoding: read back what the resolve parked
    /// [`PARK_LAG`] frames ago, forget what this frame's `changed` bricks
    /// (all of them when not `complete`) made stale, and upload the parked
    /// pages of chunks back in their window within the frame's budget.
    /// Returns the ms it waited for the GPU's readback.
    pub fn park_begin(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        settings: &RenderSettings,
        changed: &[(u8, IVec3)],
        complete: bool,
    ) -> f32 {
        let Some(l) = self.light else {
            return 0.0;
        };
        let mut waited = 0.0;
        let on = self.light_on && settings.light_park_mb > 0;
        let p = &mut self.park;
        p.on = on;
        p.stats.parked = 0;
        p.store.set_budget((settings.light_park_mb as u64) << 20);
        let slot = p.frame % SLOTS;
        match &mut p.recent[slot] {
            Some(list) if complete => {
                list.clear();
                list.extend_from_slice(changed);
            }
            r => *r = complete.then(|| changed.to_vec()),
        }
        let now = Stamp {
            edits: self.edit_frames,
            emits: self.emit_frames,
        };
        // Frame f - PARK_LAG's slot (blocking if the GPU is that far
        // behind: what is restored never depends on timing).
        let back = (p.frame + 1) % SLOTS;
        if p.readbacks[back].copied {
            let rb = &mut p.readbacks[back];
            let wait = std::time::Instant::now();
            while rb.state.load(Ordering::Acquire) == PENDING {
                if let Err(e) = device.poll(wgpu::PollType::wait_indefinitely()) {
                    log::warn!("light park readback: {e}");
                    break;
                }
            }
            waited = wait.elapsed().as_secs_f32() * 1000.0;
            if rb.state.load(Ordering::Acquire) == READY {
                let pages = rb.take_pages();
                rb.buffer.unmap();
                p.stats.parked = p.store.put_slot(pages);
            }
            rb.state.store(FREE, Ordering::Release);
            rb.copied = false;
        }
        // Changes since that slot's frame (its own were never parked).
        if p.recent.iter().any(Option::is_none) {
            p.store.clear();
            p.table.reset();
            p.waiting.clear();
            p.clear_table = true;
        } else {
            invalidate_recent(
                &mut p.store,
                &mut p.table,
                &p.recent,
                p.frame,
                frames_to_apply(p.stats.parked),
                &mut Scratch {
                    bits: &mut p.bits,
                    keys: &mut p.scratch,
                    removed: &mut p.removed,
                    slot_writes: &mut p.slot_writes,
                },
            );
            p.removed.clear();
        }
        if !on {
            p.slot_writes.clear();
            return waited;
        }
        if p.clear_table {
            // Zeroed in record_park_copy, after this frame's writes.
            p.slot_writes.clear();
            return waited;
        }
        // Upload within the budget.
        let mut sent = 0u32;
        while sent < UPLOAD_VEC4_PER_FRAME {
            let Some((level, chunk)) = p.waiting.pop_front() else {
                break;
            };
            for (key, rec) in p.store.chunk_pages(level, chunk) {
                let (flags, cap) = rec.restore_flags(now);
                let Some(at) = p.table.insert(*key, rec, flags, cap, &mut p.slot_writes) else {
                    continue;
                };
                let base = (l.rarena as u64 + at as u64 * 4) * 4;
                queue.write_buffer(
                    &self.buffers.entries,
                    base,
                    bytemuck::cast_slice(&rec.masks),
                );
                queue.write_buffer(
                    &self.buffers.entries,
                    base + (RECORD_HEAD_VEC4 as u64 - 1) * 16,
                    bytemuck::cast_slice(&rec.entries),
                );
                sent += RECORD_HEAD_VEC4 + rec.entries.len() as u32;
            }
        }
        for (s, w) in p.slot_writes.drain(..) {
            debug_assert!(s < RESTORE_SLOTS);
            queue.write_buffer(
                &self.buffers.entries,
                (l.rtable as u64 + s as u64 * 8) * 4,
                bytemuck::cast_slice(&w),
            );
        }
        if p.now {
            // This frame's park counters start at zero.
            queue.write_buffer(
                &self.buffers.words,
                (l.work + LW_PARK_USED) as u64 * 4,
                bytemuck::cast_slice(&[0u32; 2]),
            );
            p.readbacks[p.frame % SLOTS].stamp = now;
        }
        waited
    }

    /// After the resolve: copy this frame's park slot for the CPU (and
    /// zero the restore table when the store was dropped).
    pub fn record_park_copy(&mut self, encoder: &mut wgpu::CommandEncoder) {
        let (Some(l), true) = (self.light, self.park.on) else {
            return;
        };
        let p = &mut self.park;
        if std::mem::take(&mut p.clear_table) {
            encoder.clear_buffer(
                &self.buffers.entries,
                l.rtable as u64 * 4,
                Some(RESTORE_SLOTS as u64 * 32),
            );
        }
        if !p.now {
            return;
        }
        let rb = &mut p.readbacks[p.frame % SLOTS];
        if rb.state.load(Ordering::Acquire) != FREE {
            return;
        }
        encoder.copy_buffer_to_buffer(
            &self.buffers.words,
            (l.work + LW_PARK_USED) as u64 * 4,
            &rb.buffer,
            0,
            8,
        );
        encoder.copy_buffer_to_buffer(
            &self.buffers.entries,
            l.park as u64 * 4,
            &rb.buffer,
            HEAD_BYTES,
            PARK_VEC4 as u64 * 16,
        );
        rb.copied = true;
    }

    /// After the frame's submit: map what [`RadianceCache::record_park_copy`]
    /// copied, and move to the next frame.
    pub fn park_after_submit(&mut self) {
        let p = &mut self.park;
        let rb = &mut p.readbacks[p.frame % SLOTS];
        if rb.copied && rb.state.load(Ordering::Acquire) == FREE {
            let state = rb.state.clone();
            state.store(PENDING, Ordering::Release);
            let (pages, buffer, stamp) = (rb.pages.clone(), rb.buffer.clone(), rb.stamp);
            rb.buffer
                .slice(..)
                .map_async(wgpu::MapMode::Read, move |r| {
                    // Its pages are built on the pool from now, ready by
                    // its readback frame (what they hold does not depend
                    // on when).
                    if r.is_ok()
                        && let Ok(mut t) = pages.lock()
                    {
                        *t = Some(
                            lithium_core::work::engine()
                                .spawn(Priority::Frame, move || read_pages(&buffer, stamp)),
                        );
                    }
                    state.store(if r.is_ok() { READY } else { FREE }, Ordering::Release);
                });
        }
        p.frame += 1;
    }

    /// The RAM store's numbers.
    pub fn park_stats(&self) -> ParkStats {
        self.park.stats()
    }
}

/// How many of the last frames' changed lists a frame applies to the store
/// and the restore table, given the records it read back: all [`PARK_LAG`]
/// when it read some (they were parked before those frames), else its own
/// (both gain pages only from a readback and from the store after this, and
/// every page they hold already saw the earlier lists; re-applying them
/// cost the frames after a fire's tick about 0.7 ms).
fn frames_to_apply(read: usize) -> usize {
    if read > 0 { PARK_LAG } else { 1 }
}

/// What `invalidate_recent` works in and writes: the bitmap, the table's
/// scratch keys, the store's removed keys and the table's slot writes.
struct Scratch<'a> {
    bits: &'a mut BrickBits,
    keys: &'a mut Vec<PageKey>,
    removed: &'a mut Vec<PageKey>,
    slot_writes: &'a mut Vec<SlotWrite>,
}

/// Forget, in `store` and `table`, the pages of the bricks changed in the
/// last `frames` frames' lists (from `frame`'s slot of `recent` back) and
/// of their 26 neighbours: those bricks marked on a bitmap, then each chunk
/// holding one taken as a range of the store and the table (the same pages
/// go as a brick and a neighbour at a time, in another order, which the
/// store, the table and the GPU's slots do not depend on). Changes too far
/// apart for the bitmap take the bricks one at a time.
fn invalidate_recent(
    store: &mut LightPark,
    table: &mut RestoreTable,
    recent: &[Option<Vec<(u8, IVec3)>>],
    frame: usize,
    frames: usize,
    s: &mut Scratch<'_>,
) {
    if store.is_empty() && table.is_empty() {
        return;
    }
    let lists = || {
        (0..frames).flat_map(move |k| {
            recent[(frame + SLOTS - k) % SLOTS]
                .as_deref()
                .unwrap_or(&[])
                .iter()
        })
    };
    let neighbours =
        |gb: IVec3| (0..27).map(move |i| gb + IVec3::new(i % 3 - 1, i / 3 % 3 - 1, i / 9 - 1));
    if !s.bits.reset(lists(), 1) {
        for &(level, gb) in lists() {
            store.invalidate(level, gb, s.removed);
            for b in neighbours(gb) {
                table.remove(&PageKey::of_brick(level, b), s.slot_writes);
            }
        }
        return;
    }
    for &(level, gb) in lists() {
        for b in neighbours(gb) {
            s.bits.insert(level, b);
        }
    }
    let bits = &*s.bits;
    for (level, chunk) in bits.chunks() {
        let base = chunk * 8;
        let gone = |b: u16| {
            let b = b as i32;
            bits.contains(level, base + IVec3::new(b % 8, b / 8 % 8, b / 64))
        };
        store.invalidate_chunk(level, chunk, gone, s.removed);
        table.remove_chunk(level, chunk, gone, s.keys, s.slot_writes);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn readback_slots_never_collide() {
        // Frame f writes f % SLOTS and reads (f + 1) % SLOTS, which frame
        // f - PARK_LAG wrote.
        for f in PARK_LAG..100 {
            assert_ne!(f % SLOTS, (f + 1) % SLOTS);
            assert_eq!((f + 1) % SLOTS, (f - PARK_LAG) % SLOTS);
        }
        assert_eq!(crate::passes::light_pages::park::MASK_WORDS % 4, 0);
    }

    /// Reference invalidation: every brick's 27 pages looked up in the
    /// store and the table.
    fn invalidate_by_brick(
        store: &mut LightPark,
        table: &mut RestoreTable,
        recent: &[Option<Vec<(u8, IVec3)>>],
        frame: usize,
        frames: usize,
        removed: &mut Vec<PageKey>,
        slot_writes: &mut Vec<SlotWrite>,
    ) {
        for k in 0..frames {
            let list = recent[(frame + SLOTS - k) % SLOTS]
                .as_deref()
                .unwrap_or(&[]);
            for &(level, gb) in list {
                store.invalidate(level, gb, removed);
                for z in -1..=1 {
                    for y in -1..=1 {
                        for x in -1..=1 {
                            let key = PageKey::of_brick(level, gb + IVec3::new(x, y, z));
                            table.remove(&key, slot_writes);
                        }
                    }
                }
            }
        }
    }

    /// Applying only a frame's own changed list unless it read pages back,
    /// by chunk ranges (C2), removes exactly what re-applying the last
    /// [`PARK_LAG`] lists every frame a brick at a time removes, over
    /// random frames of changes (some too far apart for the bitmap),
    /// readbacks and uploads to the restore table.
    #[test]
    fn the_own_list_removes_what_every_recent_list_removes() {
        use crate::passes::light_pages::park::MASK_WORDS;
        let mut h = 17u32;
        let mut next = |n: u32| {
            h = h.wrapping_mul(0x9E37_79B1).wrapping_add(0x7F4A_7C15);
            (h >> 8) % n
        };
        let masks: Vec<u32> = (0..MASK_WORDS).collect();
        let entries: Vec<[u32; 4]> = (0..4).map(|i| [i, 0, 255 << 24, 0]).collect();
        // Both sides: store, table, removed, slot writes.
        let mut sides: Vec<_> = (0..2)
            .map(|_| {
                (
                    LightPark::new(1 << 30),
                    RestoreTable::default(),
                    Vec::new(),
                    Vec::new(),
                )
            })
            .collect();
        let mut recent = vec![Some(Vec::new()); SLOTS];
        let mut universe = Vec::new();
        let (mut readbacks, mut removed) = (0, 0);
        // Bricks in a small box, so changes hit pages often.
        let brick = |next: &mut dyn FnMut(u32) -> u32| {
            let level = next(2) as u8;
            let b = IVec3::new(next(12) as i32 - 2, next(4) as i32, next(12) as i32 - 6);
            (level, b)
        };
        let (mut bits, mut scratch) = (BrickBits::default(), Vec::<PageKey>::new());
        for frame in 0..400 {
            let mut changed: Vec<_> = (0..next(4) * next(3)).map(|_| brick(&mut next)).collect();
            if next(10) == 0 {
                changed.push((0, IVec3::new(5000, 0, 5000)));
            }
            recent[frame % SLOTS] = Some(changed);
            let read = if next(4) == 0 {
                1 + next(30) as usize
            } else {
                0
            };
            let keys: Vec<_> = (0..read)
                .map(|_| {
                    let (level, b) = brick(&mut next);
                    PageKey::of_brick(level, b)
                })
                .collect();
            universe.extend_from_slice(&keys);
            readbacks += usize::from(read > 0);
            let uploads: Vec<_> = (0..next(6))
                .filter_map(|_| {
                    universe
                        .get(next(universe.len().max(1) as u32) as usize)
                        .copied()
                })
                .collect();
            for (i, (store, table, gone, writes)) in sides.iter_mut().enumerate() {
                for &k in &keys {
                    store.insert(k, &masks, &entries, Stamp::default());
                }
                gone.clear();
                writes.clear();
                if i == 0 {
                    let mut s = Scratch {
                        bits: &mut bits,
                        keys: &mut scratch,
                        removed: gone,
                        slot_writes: writes,
                    };
                    invalidate_recent(store, table, &recent, frame, frames_to_apply(read), &mut s);
                } else {
                    invalidate_by_brick(store, table, &recent, frame, PARK_LAG, gone, writes);
                }
                for k in &uploads {
                    if let Some(rec) = store.get(k) {
                        table.insert(*k, rec, 0, 255, writes);
                    }
                }
            }
            for side in &mut sides {
                side.2.sort_unstable();
                side.3.sort_unstable();
            }
            let (a, b) = (&sides[0], &sides[1]);
            assert_eq!(a.2, b.2, "frame {frame}: the store's removals");
            assert_eq!(a.3, b.3, "frame {frame}: the table's slot writes");
            assert_eq!((a.0.len(), a.1.len()), (b.0.len(), b.1.len()));
            for k in &universe {
                assert_eq!(a.0.get(k).is_some(), b.0.get(k).is_some());
                assert_eq!(a.1.contains(k), b.1.contains(k));
            }
            removed += a.2.len();
        }
        assert!(readbacks > 50 && removed > 100, "{readbacks} {removed}");
    }
}
