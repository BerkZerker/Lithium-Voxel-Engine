//! Per-frame CPU profile of the interactive app and the frame history the
//! overlay plots (ARCHITECTURE §9).

/// Frames kept for the overlay's history plot and fps readout.
pub(crate) const HISTORY: usize = 240;

/// Weight of a new frame in the overlay's smoothed stage times.
const EMA_ALPHA: f32 = 0.05;

/// CPU time of one frame by stage, in milliseconds.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub(crate) struct CpuStages {
    /// Camera controller, picking and brush edits.
    pub update: f32,
    /// The sound map and the mixer's frame (`Audio::update`, tracked
    /// separately from `update`).
    pub audio: f32,
    /// `Streamer::update` (recentre, receive, insert).
    pub streaming: f32,
    /// Tick simulation (`lithium-sim`) ticks run this frame.
    pub sim: f32,
    /// World upload and uniforms (`RendererStats::cpu_upload_ms`).
    pub upload: f32,
    /// Command encoding and submit (`RendererStats::cpu_encode_ms`).
    pub encode: f32,
    /// egui overlay: layout, tessellation, upload, draw submit.
    pub overlay: f32,
    /// `Queue::present`.
    pub present: f32,
}

impl CpuStages {
    /// Stage names in [`CpuStages::values`] order.
    pub(crate) const NAMES: [&'static str; 8] = [
        "update",
        "audio",
        "streaming",
        "sim",
        "upload",
        "encode",
        "overlay",
        "present",
    ];

    /// Stage times in [`CpuStages::NAMES`] order.
    pub(crate) fn values(&self) -> [f32; 8] {
        [
            self.update,
            self.audio,
            self.streaming,
            self.sim,
            self.upload,
            self.encode,
            self.overlay,
            self.present,
        ]
    }

    /// Sum of all stages: the CPU time of the frame, excluding the wait
    /// for a swapchain image.
    pub(crate) fn total(&self) -> f32 {
        self.values().iter().sum()
    }

    fn blend(&mut self, new: &CpuStages, alpha: f32) {
        let mix = |a: &mut f32, b: f32| *a += alpha * (b - *a);
        mix(&mut self.update, new.update);
        mix(&mut self.audio, new.audio);
        mix(&mut self.streaming, new.streaming);
        mix(&mut self.sim, new.sim);
        mix(&mut self.upload, new.upload);
        mix(&mut self.encode, new.encode);
        mix(&mut self.overlay, new.overlay);
        mix(&mut self.present, new.present);
    }
}

/// One frame of the history.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub(crate) struct FrameRecord {
    /// Time since the previous frame started (ms).
    pub interval: f32,
    /// CPU time of the frame (ms, [`CpuStages::total`]).
    pub cpu: f32,
    /// Sum of the last GPU pass times (ms); 0 without timestamps.
    pub gpu: f32,
}

/// The last [`HISTORY`] frames (fixed ring, no allocation) and smoothed
/// stage times.
#[derive(Debug, Clone)]
pub(crate) struct FrameHistory {
    frames: [FrameRecord; HISTORY],
    next: usize,
    len: usize,
    stages: CpuStages,
    /// Time spent waiting for a swapchain image, smoothed (ms).
    acquire: f32,
}

impl Default for FrameHistory {
    fn default() -> Self {
        Self {
            frames: [FrameRecord::default(); HISTORY],
            next: 0,
            len: 0,
            stages: CpuStages::default(),
            acquire: 0.0,
        }
    }
}

impl FrameHistory {
    /// Record a frame.
    pub(crate) fn push(&mut self, record: FrameRecord, stages: &CpuStages, acquire_ms: f32) {
        self.frames[self.next] = record;
        self.next = (self.next + 1) % HISTORY;
        let alpha = if self.len == 0 { 1.0 } else { EMA_ALPHA };
        self.len = (self.len + 1).min(HISTORY);
        self.stages.blend(stages, alpha);
        self.acquire += alpha * (acquire_ms - self.acquire);
    }

    /// Frames oldest first.
    pub(crate) fn iter(&self) -> impl Iterator<Item = &FrameRecord> {
        let start = (self.next + HISTORY - self.len) % HISTORY;
        (0..self.len).map(move |i| &self.frames[(start + i) % HISTORY])
    }

    /// Number of frames recorded (at most [`HISTORY`]).
    pub(crate) fn len(&self) -> usize {
        self.len
    }

    /// Mean frame interval over the history (ms).
    pub(crate) fn mean_interval_ms(&self) -> f32 {
        if self.len == 0 {
            return 0.0;
        }
        self.iter().map(|f| f.interval).sum::<f32>() / self.len as f32
    }

    /// Largest frame interval in the history (ms).
    pub(crate) fn max_interval_ms(&self) -> f32 {
        self.iter().map(|f| f.interval).fold(0.0, f32::max)
    }

    /// Medians of the GPU and CPU times of the last `n` frames (at most
    /// [`HISTORY`]); `None` while fewer were recorded. Sorts on the stack.
    pub(crate) fn p50_last(&self, n: usize) -> Option<(f32, f32)> {
        let n = n.min(HISTORY);
        if n == 0 || self.len < n {
            return None;
        }
        let mut gpu = [0.0f32; HISTORY];
        let mut cpu = [0.0f32; HISTORY];
        for (i, f) in self.iter().skip(self.len - n).enumerate() {
            gpu[i] = f.gpu;
            cpu[i] = f.cpu;
        }
        let median = |v: &mut [f32]| {
            v.sort_unstable_by(f32::total_cmp);
            v[v.len() / 2]
        };
        Some((median(&mut gpu[..n]), median(&mut cpu[..n])))
    }

    /// Smoothed CPU stage times.
    pub(crate) fn stages(&self) -> &CpuStages {
        &self.stages
    }

    /// Smoothed swapchain wait (ms).
    pub(crate) fn acquire_ms(&self) -> f32 {
        self.acquire
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn history_ring_keeps_the_last_frames_in_order() {
        let mut h = FrameHistory::default();
        let s = CpuStages {
            update: 1.0,
            present: 2.0,
            ..CpuStages::default()
        };
        assert_eq!(s.total(), 3.0);
        for i in 0..HISTORY + 10 {
            let r = FrameRecord {
                interval: i as f32,
                cpu: 0.0,
                gpu: 0.0,
            };
            h.push(r, &s, 0.5);
        }
        assert_eq!(h.len(), HISTORY);
        let v: Vec<f32> = h.iter().map(|f| f.interval).collect();
        assert_eq!(v[0], 10.0);
        assert_eq!(v[HISTORY - 1], (HISTORY + 9) as f32);
        assert_eq!(h.max_interval_ms(), (HISTORY + 9) as f32);
        assert!((h.stages().update - 1.0).abs() < 1e-6);
        assert!((h.acquire_ms() - 0.5).abs() < 1e-6);
    }

    #[test]
    fn p50_takes_the_median_of_the_last_frames() {
        let mut h = FrameHistory::default();
        let s = CpuStages::default();
        assert_eq!(h.p50_last(3), None);
        for (gpu, cpu) in [(9.0, 1.0), (1.0, 5.0), (3.0, 2.0), (2.0, 4.0)] {
            let r = FrameRecord {
                interval: 16.0,
                cpu,
                gpu,
            };
            h.push(r, &s, 0.0);
        }
        assert_eq!(h.p50_last(3), Some((2.0, 4.0)));
        assert_eq!(h.p50_last(5), None);
    }
}
