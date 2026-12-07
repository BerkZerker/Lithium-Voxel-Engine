//! GPU pass timing with timestamp queries (ARCHITECTURE §7 "GPU timing").
//!
//! One begin/end timestamp pair per pass, resolved into a buffer and copied
//! to one of three readback buffers in rotation. Readbacks are mapped
//! asynchronously and collected on later frames; when all three are busy the
//! frame is not timed (and counted as untimed), so the CPU never waits for
//! the GPU. Every collected frame becomes a [`GpuSample`] in a bounded queue
//! that benchmarks drain, so no sample is lost when two readbacks finish at
//! once.
//!
//! Each pass is validated on its own: a pass whose timestamps are missing
//! or run backwards is left out of that frame's sample instead of discarding
//! the frame. Two passes are not timed with timestamps at all:
//!
//! - an empty pass (the beam pre-pass when it is off, the cloud field on
//!   frames with nothing to refresh) records no timestamps and reports
//!   0 ms. It must be marked ([`GpuTimer::mark_empty`]), not encoded as a
//!   compute pass without dispatches: Apple Silicon / Metal leaves such
//!   a pass's query slots unwritten, so they hold an earlier frame's
//!   timestamps (causing the total to span from frame 1 and grow to the
//!   run's length);
//! - render passes on backends whose render-pass timestamps are unreliable
//!   (Metal on Apple GPUs samples the start of the vertex stage and the end
//!   of the fragment stage, and the end often reads earlier than the begin)
//!   are reported as untimed.
//!
//! A pass whose timestamp writes were never handed out this frame (not
//! encoded, and not marked empty) is reported as missing rather than read
//! from query slots that may hold another frame's timestamps.

use std::cell::Cell;
use std::collections::VecDeque;
use std::sync::Arc;
use std::sync::atomic::{AtomicU8, Ordering};

/// Passes that are timed, in order (`atrous` covers all its iterations).
pub const PASS_NAMES: [&str; PASS_COUNT] = [
    "sky",
    "beam",
    "primary",
    "lighting",
    "emissive",
    "cache",
    "temporal",
    "atrous",
    "specular",
    "fog",
    "exposure",
    "taa",
    "composite",
    "accel",
    "bounce",
    "cache_update",
    "spray",
    "sway",
    "clouds",
    "cloud_view",
    "ao",
    "bloom",
    "upsample",
    "fog_emissive",
    "face_light",
    "face_emitters",
    "view_model",
    "waves",
    "smoke",
    "smoke_view",
    "pages_resolve",
];
/// Number of timed passes.
pub const PASS_COUNT: usize = 31;
// GpuTimer::handed holds a bit per pass.
const _: () = assert!(PASS_COUNT <= 64);
/// Index of each pass in [`PASS_NAMES`].
pub mod pass {
    /// Sky lookup tables.
    pub const SKY: usize = 0;
    /// Beam pre-pass (an empty pass when it is off).
    pub const BEAM: usize = 1;
    /// Primary rays.
    pub const PRIMARY: usize = 2;
    /// Shadow and bounce rays.
    pub const LIGHTING: usize = 3;
    /// ReSTIR DI for emissive voxels (empty without lights).
    pub const EMISSIVE: usize = 4;
    /// The light pages' upkeep and samples (empty while they are off).
    pub const CACHE: usize = 5;
    /// Temporal accumulation.
    pub const TEMPORAL: usize = 6;
    /// À-trous filter, all iterations.
    pub const ATROUS: usize = 7;
    /// GGX specular rays and their resolve (empty when off).
    pub const SPECULAR: usize = 8;
    /// Froxel volumetric fog (empty when off).
    pub const FOG: usize = 9;
    /// Auto exposure histogram and adaptation (empty when it is off).
    pub const EXPOSURE: usize = 10;
    /// Temporal anti-aliasing (empty when off).
    pub const TAA: usize = 11;
    /// Tonemap and debug views (a render pass).
    pub const COMPOSITE: usize = 12;
    /// Ray-query acceleration structure builds (empty with the compute
    /// backend and on frames without builds). Recorded first in the frame,
    /// timed by an empty compute pass on each side
    /// ([`super::GpuTimer::bracket_writes`]).
    pub const ACCEL: usize = 13;
    /// The lighting pass's `bounce` entry alone, inside [`LIGHTING`] (timed
    /// only with [`super::GpuTimer::set_split`], else empty).
    pub const BOUNCE: usize = 14;
    /// The light pages' `cache_update` entry alone, inside [`CACHE`] (timed
    /// only with [`super::GpuTimer::set_split`], else empty).
    pub const CACHE_UPDATE: usize = 15;
    /// Water spray splats (empty without spray).
    pub const SPRAY: usize = 16;
    /// The foliage sway's field (empty while the sway is not drawn).
    pub const SWAY: usize = 17;
    /// The voxel cloud layer's cell window and shadow map (empty while the
    /// clouds are off or nothing needs refreshing).
    pub const CLOUDS: usize = 18;
    /// The voxel cloud layer seen from the camera, per pixel (empty while
    /// the clouds are off).
    pub const CLOUD_VIEW: usize = 19;
    /// Short-range ambient occlusion: its rays and resolve (empty while it
    /// is off).
    pub const AO: usize = 20;
    /// Bloom: bright-pass, downsampling and upsampling (empty while it is
    /// off).
    pub const BLOOM: usize = 21;
    /// Half-resolution lighting's joint bilateral upsample (empty at
    /// `lighting_scale` 1). The lighting G-buffer is written by the primary
    /// pass.
    pub const UPSAMPLE: usize = 22;
    /// The fog's emitters and sky probe (empty while both `[fog] emitters`
    /// and `[fog] sky_occlusion` are off).
    pub const FOG_EMISSIVE: usize = 23;
    /// One indirect light per voxel face of a dynamic object (empty while
    /// no objects exist).
    pub const FACE_LIGHT: usize = 24;
    /// One emitter light per voxel face of a dynamic object, before the
    /// temporal pass (empty while no objects exist or without emitter
    /// light).
    pub const FACE_EMITTERS: usize = 25;
    /// The held view over the composited frame (a render pass; empty
    /// while nothing is held or it is off).
    pub const VIEW_MODEL: usize = 26;
    /// Still water's wave map (`water::WaveMap`), before the primary
    /// pass while waves are drawn.
    pub const WAVES: usize = 27;
    /// Fire's smoke volume's step (about 30 a second; empty on frames
    /// without one or without smoke).
    pub const SMOKE: usize = 28;
    /// Fire's smoke seen from the camera, per pixel (empty without
    /// smoke).
    pub const SMOKE_VIEW: usize = 29;
    /// The light pages' start of the frame: the resolve and the reopen of
    /// the changed bricks' neighbours (empty while the pages are off; it
    /// was untimed, 6 ms on a big fire's tick frames).
    pub const PAGES_RESOLVE: usize = 30;
    /// The sub-passes timed only with [`super::GpuTimer::set_split`]
    /// (reports leave their rows out while they are empty).
    pub const SPLIT_PASSES: [usize; 2] = [BOUNCE, CACHE_UPDATE];
    /// The passes that are render passes (the rest are compute passes).
    pub const RENDER_PASSES: [usize; 2] = [COMPOSITE, VIEW_MODEL];
}
/// Readback buffers in flight.
const RING: usize = 3;
/// Weight of a new sample in the rolling average.
const EMA_ALPHA: f32 = 0.05;
/// Finished samples kept for [`GpuTimer::drain_samples`]; older ones are
/// dropped (and counted) when nobody drains the queue.
const QUEUE_CAPACITY: usize = 256;

const FREE: u8 = 0;
const PENDING: u8 = 1;
const READY: u8 = 2;

/// How a pass was recorded in one frame.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PassRecord {
    /// With begin and end timestamps.
    Timed,
    /// Empty (no work, no timestamps): reported as 0 ms.
    Empty,
    /// Not timed (no timestamps on this backend, or the pass was not
    /// encoded this frame): reported as missing.
    Untimed,
}

/// One frame's GPU timings.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct GpuSample {
    /// Milliseconds per pass; `None` when the pass was untimed or its
    /// timestamps were invalid this frame.
    pub pass_ms: [Option<f32>; PASS_COUNT],
    /// Milliseconds from the earliest valid begin to the latest valid end
    /// (the GPU time of the frame's timed passes, gaps included, overlaps
    /// once: Apple GPUs run independent compute passes concurrently, so
    /// the total can be well under the passes' sum); `None` when no pass
    /// was validly timed.
    pub total_ms: Option<f32>,
    /// The renderer's frame number ([`GpuTimer::frame`]) this sample
    /// timed: readbacks land a few frames late.
    pub frame: u64,
    /// The earliest valid begin and latest valid end on the GPU's clock,
    /// nanoseconds (gaps between frames' spans are GPU time outside the
    /// timed passes: uploads, the overlay, idle).
    pub span_ns: Option<(u64, u64)>,
}

/// This frame's records with every timed pass whose timestamp writes were
/// not handed out (bit `p` of `handed`) made untimed: the pass was not
/// encoded, and its query slots may hold another frame's timestamps.
pub fn encoded_record(record: &[PassRecord; PASS_COUNT], handed: u64) -> [PassRecord; PASS_COUNT] {
    std::array::from_fn(|p| match record[p] {
        PassRecord::Timed if handed & (1 << p) == 0 => PassRecord::Untimed,
        r => r,
    })
}

/// Turn one frame's raw timestamps into a sample: passes are validated one
/// by one (a zero begin or an end before the begin invalidates only that
/// pass) and the total is the span of the valid passes.
pub fn sample_from_timestamps(
    ts: &[u64; PASS_COUNT * 2],
    record: &[PassRecord; PASS_COUNT],
    period_ns: f32,
) -> GpuSample {
    let to_ms = |ticks: u64| ticks as f32 * period_ns * 1e-6;
    let mut s = GpuSample::default();
    let mut span: Option<(u64, u64)> = None;
    for p in 0..PASS_COUNT {
        let (begin, end) = (ts[2 * p], ts[2 * p + 1]);
        s.pass_ms[p] = match record[p] {
            PassRecord::Empty => Some(0.0),
            PassRecord::Untimed => None,
            PassRecord::Timed if begin == 0 || end < begin => None,
            PassRecord::Timed => {
                span = Some(span.map_or((begin, end), |(b, e)| (b.min(begin), e.max(end))));
                Some(to_ms(end - begin))
            }
        };
    }
    s.total_ms = span.map(|(b, e)| to_ms(e - b));
    let ns = |ticks: u64| (ticks as f64 * period_ns as f64) as u64;
    s.span_ns = span.map(|(b, e)| (ns(b), ns(e)));
    s
}

struct Slot {
    buffer: wgpu::Buffer,
    state: Arc<AtomicU8>,
    record: [PassRecord; PASS_COUNT],
    frame: u64,
}

/// Running per-pass sums since the last [`GpuTimer::reset`].
#[derive(Debug, Clone, Copy, Default)]
struct Sums {
    pass_ms: [f64; PASS_COUNT],
    pass_n: [u64; PASS_COUNT],
    frames: u64,
    untimed_frames: u64,
}

/// Per-pass GPU times: rolling averages for the overlay and a queue of
/// every collected frame for benchmarks.
pub struct GpuTimer {
    queries: Option<(wgpu::QuerySet, wgpu::Buffer)>,
    ring: Vec<Slot>,
    current: Option<usize>,
    /// This frame's record per pass (set while encoding).
    frame_record: [PassRecord; PASS_COUNT],
    /// Bit per pass whose timestamp writes were handed out this frame.
    handed: Cell<u64>,
    render_pass_timestamps: bool,
    period_ns: f32,
    average_ms: [f32; PASS_COUNT],
    average_total_ms: f32,
    last: GpuSample,
    sums: Sums,
    finished: VecDeque<GpuSample>,
    dropped: u64,
    /// Time the sub-passes ([`pass::BOUNCE`], [`pass::CACHE_UPDATE`]) in
    /// passes of their own.
    split: bool,
    /// Frames begun.
    frame: u64,
}

impl std::fmt::Debug for GpuTimer {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("GpuTimer")
            .field("enabled", &self.enabled())
            .field("average_ms", &self.average_ms)
            .finish_non_exhaustive()
    }
}

impl GpuTimer {
    /// A timer; inert when `enabled` is false (no `TIMESTAMP_QUERY`).
    /// `render_pass_timestamps` is false on backends whose render-pass
    /// timestamps cannot be trusted ([`crate::GpuContext::render_pass_timestamps_reliable`]).
    pub fn new(
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        enabled: bool,
        render_pass_timestamps: bool,
    ) -> Self {
        let bytes = (PASS_COUNT * 2 * 8) as u64;
        let queries = enabled.then(|| {
            let set = device.create_query_set(&wgpu::QuerySetDescriptor {
                label: Some("pass timestamps"),
                ty: wgpu::QueryType::Timestamp,
                count: (PASS_COUNT * 2) as u32,
            });
            let resolve = device.create_buffer(&wgpu::BufferDescriptor {
                label: Some("timestamp resolve"),
                size: bytes,
                usage: wgpu::BufferUsages::QUERY_RESOLVE | wgpu::BufferUsages::COPY_SRC,
                mapped_at_creation: false,
            });
            (set, resolve)
        });
        let ring = if enabled {
            (0..RING)
                .map(|i| Slot {
                    buffer: device.create_buffer(&wgpu::BufferDescriptor {
                        label: Some(&format!("timestamp readback {i}")),
                        size: bytes,
                        usage: wgpu::BufferUsages::MAP_READ | wgpu::BufferUsages::COPY_DST,
                        mapped_at_creation: false,
                    }),
                    state: Arc::new(AtomicU8::new(FREE)),
                    record: [PassRecord::Timed; PASS_COUNT],
                    frame: 0,
                })
                .collect()
        } else {
            Vec::new()
        };
        Self {
            queries,
            ring,
            current: None,
            frame_record: [PassRecord::Timed; PASS_COUNT],
            handed: Cell::new(0),
            render_pass_timestamps,
            period_ns: queue.get_timestamp_period(),
            average_ms: [0.0; PASS_COUNT],
            average_total_ms: 0.0,
            last: GpuSample::default(),
            sums: Sums::default(),
            finished: VecDeque::with_capacity(QUEUE_CAPACITY),
            dropped: 0,
            split: false,
            frame: 0,
        }
    }

    /// Time the lighting pass's `bounce` entry and the radiance cache's
    /// `cache_update` entry on their own (rows `bounce` and
    /// `cache_update`; `lighting` and `cache` still span their whole
    /// work), for profiling (`--split-timing`). Each splits its pass in
    /// three compute passes, so the split frame costs a few microseconds
    /// more; off by default.
    pub fn set_split(&mut self, on: bool) {
        self.split = on;
    }

    /// Whether the sub-passes are timed on their own ([`Self::set_split`]).
    pub fn split(&self) -> bool {
        self.split
    }

    /// Whether timestamps are recorded at all.
    pub fn enabled(&self) -> bool {
        self.queries.is_some()
    }

    /// Collect finished readbacks (non-blocking) and pick a free readback
    /// buffer for this frame, if any.
    pub fn begin_frame(&mut self, device: &wgpu::Device) {
        self.frame += 1;
        self.collect_ready(device);
        if !self.enabled() {
            return;
        }
        self.current = self
            .ring
            .iter()
            .position(|s| s.state.load(Ordering::Acquire) == FREE);
        if self.current.is_none() {
            self.sums.untimed_frames += 1;
        }
        self.frame_record = [PassRecord::Timed; PASS_COUNT];
        self.handed.set(0);
        if !self.split {
            self.frame_record[pass::BOUNCE] = PassRecord::Empty;
            self.frame_record[pass::CACHE_UPDATE] = PassRecord::Empty;
        }
        if !self.render_pass_timestamps {
            for p in pass::RENDER_PASSES {
                self.frame_record[p] = PassRecord::Untimed;
            }
        }
    }

    /// Collect finished readbacks without starting a frame.
    pub fn collect_ready(&mut self, device: &wgpu::Device) {
        if !self.enabled() {
            return;
        }
        // Drive map callbacks without waiting.
        if let Err(e) = device.poll(wgpu::PollType::Poll) {
            log::warn!("device poll: {e}");
        }
        for i in 0..self.ring.len() {
            if self.ring[i].state.load(Ordering::Acquire) == READY {
                self.collect(i);
            }
        }
    }

    fn collect(&mut self, i: usize) {
        let slot = &self.ring[i];
        let mut ts = [0u64; PASS_COUNT * 2];
        match slot.buffer.slice(..).get_mapped_range() {
            Ok(view) => ts.copy_from_slice(bytemuck::cast_slice(&view)),
            Err(e) => log::warn!("timestamp readback: {e}"),
        }
        slot.buffer.unmap();
        slot.state.store(FREE, Ordering::Release);
        let mut sample = sample_from_timestamps(&ts, &slot.record, self.period_ns);
        sample.frame = slot.frame;
        self.add(sample);
    }

    fn add(&mut self, sample: GpuSample) {
        let first = self.sums.frames == 0;
        let ema = |avg: f32, ms: f32| {
            if first {
                ms
            } else {
                avg + EMA_ALPHA * (ms - avg)
            }
        };
        for p in 0..PASS_COUNT {
            if let Some(ms) = sample.pass_ms[p] {
                self.average_ms[p] = ema(self.average_ms[p], ms);
                self.sums.pass_ms[p] += ms as f64;
                self.sums.pass_n[p] += 1;
            }
        }
        if let Some(ms) = sample.total_ms {
            self.average_total_ms = ema(self.average_total_ms, ms);
        }
        self.sums.frames += 1;
        self.last = sample;
        if self.finished.len() == QUEUE_CAPACITY {
            self.finished.pop_front();
            self.dropped += 1;
        }
        self.finished.push_back(sample);
    }

    /// Record pass `pass` as empty this frame (it gets no timestamps and
    /// reports 0 ms). Call before encoding it.
    pub fn mark_empty(&mut self, pass: usize) {
        self.frame_record[pass] = PassRecord::Empty;
    }

    /// The query set for pass `pass` this frame, recording that its
    /// writes were handed out (`None` when the frame is untimed or the
    /// pass is not timed).
    fn hand_out(&self, pass: usize) -> Option<&wgpu::QuerySet> {
        self.current?;
        if self.frame_record[pass] != PassRecord::Timed {
            return None;
        }
        let (set, _) = self.queries.as_ref()?;
        self.handed.set(self.handed.get() | 1 << pass);
        Some(set)
    }

    /// Timestamp writes for compute pass `pass` this frame (`None` when the
    /// frame is untimed or the pass was marked empty). The pass must
    /// dispatch work: on Metal a compute pass without dispatches leaves
    /// its timestamps unwritten (mark it empty instead).
    pub fn compute_writes(&self, pass: usize) -> Option<wgpu::ComputePassTimestampWrites<'_>> {
        let set = self.hand_out(pass)?;
        Some(wgpu::ComputePassTimestampWrites {
            query_set: set,
            beginning_of_pass_write_index: Some(2 * pass as u32),
            end_of_pass_write_index: Some(2 * pass as u32 + 1),
        })
    }

    /// Timestamp writes for the empty compute passes around pass `pass`
    /// when its work is not a compute pass (acceleration structure
    /// builds): the begin timestamp with `begin`, else the end one.
    pub fn bracket_writes(
        &self,
        pass: usize,
        begin: bool,
    ) -> Option<wgpu::ComputePassTimestampWrites<'_>> {
        let w = self.compute_writes(pass)?;
        Some(wgpu::ComputePassTimestampWrites {
            query_set: w.query_set,
            beginning_of_pass_write_index: begin.then_some(2 * pass as u32),
            end_of_pass_write_index: (!begin).then_some(2 * pass as u32 + 1),
        })
    }

    /// Timestamp writes for render pass `pass` this frame (`None` when
    /// render-pass timestamps are unreliable on this backend).
    pub fn render_writes(&self, pass: usize) -> Option<wgpu::RenderPassTimestampWrites<'_>> {
        let set = self.hand_out(pass)?;
        Some(wgpu::RenderPassTimestampWrites {
            query_set: set,
            beginning_of_pass_write_index: Some(2 * pass as u32),
            end_of_pass_write_index: Some(2 * pass as u32 + 1),
        })
    }

    /// Record the resolve and the copy into this frame's readback buffer.
    pub fn resolve(&self, encoder: &mut wgpu::CommandEncoder) {
        let (Some(i), Some((set, resolve))) = (self.current, self.queries.as_ref()) else {
            return;
        };
        encoder.resolve_query_set(set, 0..(PASS_COUNT * 2) as u32, resolve, 0);
        encoder.copy_buffer_to_buffer(resolve, 0, &self.ring[i].buffer, 0, resolve.size());
    }

    /// Start mapping this frame's readback buffer. Call after `submit`.
    pub fn after_submit(&mut self) {
        let Some(i) = self.current.take() else {
            return;
        };
        let slot = &mut self.ring[i];
        slot.record = encoded_record(&self.frame_record, self.handed.get());
        slot.frame = self.frame;
        let state = slot.state.clone();
        state.store(PENDING, Ordering::Release);
        slot.buffer.map_async(wgpu::MapMode::Read, .., move |r| {
            state.store(if r.is_ok() { READY } else { FREE }, Ordering::Release);
        });
    }

    /// The number of the frame begun last (1 for the first), which its
    /// [`GpuSample::frame`] carries.
    pub fn frame(&self) -> u64 {
        self.frame
    }

    /// Rolling average per pass in milliseconds (zeros when disabled or
    /// never timed).
    pub fn average_ms(&self) -> [f32; PASS_COUNT] {
        self.average_ms
    }

    /// Rolling average of the frame total in milliseconds.
    pub fn average_total_ms(&self) -> f32 {
        self.average_total_ms
    }

    /// The most recently collected sample.
    pub fn last(&self) -> GpuSample {
        self.last
    }

    /// Mean per pass in milliseconds since creation or [`GpuTimer::reset`]
    /// (`None` for passes without a valid sample).
    pub fn mean_ms(&self) -> [Option<f32>; PASS_COUNT] {
        std::array::from_fn(|p| {
            let n = self.sums.pass_n[p];
            (n > 0).then(|| (self.sums.pass_ms[p] / n as f64) as f32)
        })
    }

    /// Frames collected so far.
    pub fn samples(&self) -> u64 {
        self.sums.frames
    }

    /// Frames not timed because every readback buffer was busy.
    pub fn untimed_frames(&self) -> u64 {
        self.sums.untimed_frames
    }

    /// Move every collected sample, oldest first, into `out` (cleared
    /// first; reuse it across frames to avoid allocating).
    pub fn drain_samples(&mut self, out: &mut Vec<GpuSample>) {
        out.clear();
        out.extend(self.finished.drain(..));
    }

    /// Forget the averages and queued samples (e.g. after warm-up frames
    /// in a benchmark).
    pub fn reset(&mut self) {
        self.sums = Sums::default();
        self.average_ms = [0.0; PASS_COUNT];
        self.average_total_ms = 0.0;
        self.finished.clear();
        self.dropped = 0;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const T: PassRecord = PassRecord::Timed;

    #[test]
    fn metal_composite_backwards_invalidates_only_composite() {
        // Recorded Metal timestamps (µs scaled to ns): compute passes are
        // sequential, while the render pass ends before it begins. Passes
        // added later take zero time at the end of the pass before them.
        let audit: [(usize, u64, u64); 9] = [
            (pass::SKY, 900, 989),
            (pass::BEAM, 989, 1407),
            (pass::PRIMARY, 1407, 6653),
            (pass::LIGHTING, 6654, 19700),
            (pass::CACHE, 19700, 19800),
            (pass::TEMPORAL, 19800, 20257),
            (pass::ATROUS, 20257, 22700),
            (pass::EXPOSURE, 22700, 22739),
            (pass::COMPOSITE, 1165, 0),
        ];
        let mut us = [0u64; PASS_COUNT * 2];
        let mut last = 0;
        for p in 0..PASS_COUNT {
            let (b, e) = audit
                .iter()
                .find(|a| a.0 == p)
                .map_or((last, last), |a| (a.1, a.2));
            us[2 * p] = b;
            us[2 * p + 1] = e;
            if p != pass::COMPOSITE {
                last = e;
            }
        }
        let ts = us.map(|t| 1_000_000 + t * 1000);
        let s = sample_from_timestamps(&ts, &[T; PASS_COUNT], 1.0);
        for (p, ms) in s.pass_ms[..pass::COMPOSITE].iter().enumerate() {
            assert!(ms.is_some(), "pass {p}");
        }
        assert_eq!(s.pass_ms[pass::COMPOSITE], None);
        assert!((s.pass_ms[pass::LIGHTING].unwrap() - 13.046).abs() < 1e-3);
        // Span of the valid passes: 900 to 22739 µs.
        assert!((s.total_ms.unwrap() - 21.839).abs() < 1e-3);
    }

    #[test]
    fn empty_and_untimed_passes() {
        let mut record = [T; PASS_COUNT];
        record[pass::BEAM] = PassRecord::Empty;
        record[pass::COMPOSITE] = PassRecord::Untimed;
        // An empty compute pass on Metal writes zeros; it must not matter.
        let mut ts = [0u64; PASS_COUNT * 2];
        for p in 1..PASS_COUNT {
            ts[2 * p] = 1000 * p as u64;
            ts[2 * p + 1] = 1000 * p as u64 + 500;
        }
        let s = sample_from_timestamps(&ts, &record, 1.0);
        assert_eq!(s.pass_ms[pass::BEAM], Some(0.0));
        assert_eq!(s.pass_ms[pass::COMPOSITE], None);
        assert!((s.pass_ms[pass::PRIMARY].unwrap() - 0.0005).abs() < 1e-9);
        // Sky (pass 0) has zero timestamps, so it is invalid and left out;
        // the beam pass is empty; primary begins at 2000, the last pass in
        // the list ends at 1000 * (PASS_COUNT - 1) + 500.
        let end = 1000.0 * (PASS_COUNT - 1) as f32 + 500.0;
        assert!(
            (s.total_ms.unwrap() - (end - 2000.0) * 1e-6).abs() < 1e-8,
            "{:?}",
            s.total_ms
        );
        // The span on the GPU's clock: the same begin and end, in ns.
        assert_eq!(
            s.span_ns,
            Some((2000, 1000 * (PASS_COUNT as u64 - 1) + 500))
        );
    }

    #[test]
    fn stale_pass_is_missing_not_counted() {
        // Metal keeps a query slot's timestamps across frames: a pass not
        // encoded this frame still holds frame 1's pair while this frame's
        // passes run 20 s later.
        let mut ts = [0u64; PASS_COUNT * 2];
        let mut handed = 0u64;
        for p in 0..PASS_COUNT {
            let b = 20_000_000_000 + 1_000_000 * p as u64;
            ts[2 * p] = b;
            ts[2 * p + 1] = b + 500_000;
            if p != pass::CLOUDS {
                handed |= 1 << p;
            }
        }
        ts[2 * pass::CLOUDS] = 5_000_000;
        ts[2 * pass::CLOUDS + 1] = 5_738_000;
        let record = encoded_record(&[T; PASS_COUNT], handed);
        assert_eq!(record[pass::CLOUDS], PassRecord::Untimed);
        assert_eq!(record[pass::SKY], T);
        let s = sample_from_timestamps(&ts, &record, 1.0);
        assert_eq!(s.pass_ms[pass::CLOUDS], None);
        assert_eq!(s.pass_ms[pass::SKY], Some(0.5));
        // The span of this frame's passes only: 0 to (PASS_COUNT - 1) +
        // 0.5 ms.
        assert!(
            (s.total_ms.unwrap() - ((PASS_COUNT - 1) as f32 + 0.5)).abs() < 1e-3,
            "{:?}",
            s.total_ms
        );
        // Empty and untimed records stay as they are.
        let mut r = [T; PASS_COUNT];
        r[pass::BEAM] = PassRecord::Empty;
        r[pass::COMPOSITE] = PassRecord::Untimed;
        let r = encoded_record(&r, 0);
        assert_eq!(r[pass::BEAM], PassRecord::Empty);
        assert_eq!(r[pass::COMPOSITE], PassRecord::Untimed);
    }

    #[test]
    fn zero_begin_is_invalid_and_no_valid_pass_means_no_total() {
        let s = sample_from_timestamps(&[0; PASS_COUNT * 2], &[T; PASS_COUNT], 1.0);
        assert_eq!(s.pass_ms, [None; PASS_COUNT]);
        assert_eq!(s.total_ms, None);
    }
}
