//! How full the light store is, frame by frame, for the performance
//! overlay: the pages' work counters copied to a small readback ring and
//! read whenever a copy has landed (never waited for, unlike the blocking
//! `read_light_stats`).

use std::sync::Arc;
use std::sync::atomic::{AtomicU8, Ordering};

use super::RadianceCache;

/// Work words copied: `LW_BUILD_LEN` (0) to `LW_FREE_BLOCKS` (7) of
/// `light_work.wgsl`.
const WORDS: usize = 8;
const LW_BUILD_LEN: usize = 0;
const LW_BUILT: usize = 4;
const LW_FULL: usize = 5;
const LW_FREE_PAGES: usize = 6;
const LW_FREE_BLOCKS: usize = 7;
/// Readbacks in flight.
const RING: usize = 3;
/// Frames a frame that found the pool full keeps [`LightFill::full`] set
/// (a moment's fill shows long enough to read).
const FULL_HOLD: u64 = 120;

const FREE: u8 = 0;
const PENDING: u8 = 1;
const READY: u8 = 2;

/// How full the light store is (the latest counters the GPU returned).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct LightFill {
    /// Pages in use, and the pool's.
    pub pages: u32,
    /// Page capacity.
    pub page_capacity: u32,
    /// Entry blocks in use.
    pub blocks: u32,
    /// Block capacity.
    pub block_capacity: u32,
    /// The pool's bytes.
    pub pool_bytes: u64,
    /// A recent frame could not build every brick it asked for because
    /// the pool was full.
    pub full: bool,
}

struct Slot {
    buffer: wgpu::Buffer,
    state: Arc<AtomicU8>,
    copied: bool,
}

/// The readback ring and the last reading.
pub(super) struct FillIo {
    ring: Vec<Slot>,
    next: usize,
    frame: u64,
    full_frame: Option<u64>,
    fill: Option<LightFill>,
}

impl FillIo {
    pub(super) fn new(device: &wgpu::Device) -> Self {
        let ring = (0..RING)
            .map(|_| Slot {
                buffer: device.create_buffer(&wgpu::BufferDescriptor {
                    label: Some("light fill readback"),
                    size: (WORDS * 4) as u64,
                    usage: wgpu::BufferUsages::MAP_READ | wgpu::BufferUsages::COPY_DST,
                    mapped_at_creation: false,
                }),
                state: Arc::new(AtomicU8::new(FREE)),
                copied: false,
            })
            .collect();
        Self {
            ring,
            next: 0,
            frame: 0,
            full_frame: None,
            fill: None,
        }
    }

    /// The pages' regions were made again: earlier readings are gone.
    pub(super) fn reset(&mut self) {
        self.fill = None;
        self.full_frame = None;
    }

    /// Fold the counters of a landed readback into the reading. Frees
    /// are only counted when a frame builds (the allocator counts them),
    /// so a frame that built nothing keeps the last reading.
    fn read(&mut self, w: &[u32; WORDS], config: crate::passes::light_pages::LightConfig) {
        if w[LW_FULL] > 0 {
            self.full_frame = Some(self.frame);
        }
        let full = self
            .full_frame
            .is_some_and(|f| self.frame.saturating_sub(f) < FULL_HOLD);
        if w[LW_BUILD_LEN] == 0 && self.fill.is_some() {
            if let Some(f) = &mut self.fill {
                f.full = full;
            }
            return;
        }
        let used = |cap: u32, free: u32| cap.saturating_sub(free);
        self.fill = Some(LightFill {
            pages: used(config.page_capacity, w[LW_FREE_PAGES]) + w[LW_BUILT],
            page_capacity: config.page_capacity,
            blocks: used(config.block_capacity, w[LW_FREE_BLOCKS]),
            block_capacity: config.block_capacity,
            pool_bytes: config.pool_bytes(),
            full,
        });
    }
}

impl RadianceCache {
    /// After the light passes: take in the readbacks that landed, and copy
    /// this frame's counters when a ring slot is free.
    pub fn record_fill_copy(&mut self, encoder: &mut wgpu::CommandEncoder) {
        let Some(l) = self.light else {
            return;
        };
        let io = &mut self.fill;
        for i in 0..RING {
            let slot = &mut io.ring[i];
            if slot.state.load(Ordering::Acquire) != READY {
                continue;
            }
            let mut w = [0u32; WORDS];
            if let Ok(view) = slot.buffer.slice(..).get_mapped_range() {
                w.copy_from_slice(bytemuck::cast_slice(&view));
            }
            slot.buffer.unmap();
            slot.state.store(FREE, Ordering::Release);
            io.read(&w, l.config);
        }
        io.frame += 1;
        if !self.light_on {
            return;
        }
        let slot = &mut io.ring[io.next];
        if slot.state.load(Ordering::Acquire) != FREE {
            return;
        }
        encoder.copy_buffer_to_buffer(
            &self.buffers.words,
            l.work as u64 * 4,
            &slot.buffer,
            0,
            (WORDS * 4) as u64,
        );
        slot.copied = true;
        io.next = (io.next + 1) % RING;
    }

    /// After the frame's submit: map what was copied (the frame timer's
    /// poll drives the callback).
    pub fn fill_after_submit(&mut self) {
        for slot in &mut self.fill.ring {
            if !std::mem::take(&mut slot.copied) {
                continue;
            }
            let state = slot.state.clone();
            state.store(PENDING, Ordering::Release);
            slot.buffer
                .slice(..)
                .map_async(wgpu::MapMode::Read, move |r| {
                    state.store(if r.is_ok() { READY } else { FREE }, Ordering::Release);
                });
        }
    }

    /// The latest light store reading (`None`: the pages are off or no
    /// readback has landed yet).
    pub fn light_fill(&self) -> Option<LightFill> {
        self.fill.fill.filter(|_| self.light_on)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::passes::light_pages::LightConfig;

    fn words(len: u32, built: u32, full: u32, free_p: u32, free_b: u32) -> [u32; WORDS] {
        let mut w = [0; WORDS];
        w[LW_BUILD_LEN] = len;
        w[LW_BUILT] = built;
        w[LW_FULL] = full;
        w[LW_FREE_PAGES] = free_p;
        w[LW_FREE_BLOCKS] = free_b;
        w
    }

    #[test]
    fn counts_used_and_holds_full() {
        let c = LightConfig::new(64, 1024, 1 << 16, 1 << 30);
        let mut io = FillIo {
            ring: Vec::new(),
            next: 0,
            frame: 0,
            full_frame: None,
            fill: None,
        };
        io.read(
            &words(4, 3, 1, c.page_capacity - 10, c.block_capacity - 20),
            c,
        );
        let f = io.fill.expect("a reading");
        assert_eq!((f.pages, f.blocks, f.full), (13, 20, true));
        // A frame without builds keeps the counts.
        io.frame += 10;
        io.read(&words(0, 0, 0, 0, 0), c);
        assert_eq!(io.fill.expect("kept").pages, 13);
        io.frame += FULL_HOLD;
        io.read(&words(0, 0, 0, 0, 0), c);
        assert!(!io.fill.expect("kept").full);
    }
}
