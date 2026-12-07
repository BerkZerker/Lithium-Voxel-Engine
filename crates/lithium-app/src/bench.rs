//! Interactive benchmark (`--bench` without `--offscreen`): per-frame
//! interval, CPU stages, GPU passes, streaming and upload numbers,
//! summarised at exit as a [`Report`] (mean, p50, p99, max). Pair with
//! `--fly` and `--exit-after` for a reproducible flight.

use std::time::Instant;

use lithium_render::{GpuSample, Renderer, RendererStats, timing::PASS_NAMES};
use lithium_stream::StreamerStats;

use crate::cli::RenderArgs;
use crate::profile::CpuStages;
use crate::report::{Report, Series};

/// Frames in the first second are excluded from the statistics (pipeline
/// creation, first uploads).
const WARMUP_S: f64 = 1.0;

/// A frame interval or CPU time above this misses 60 Hz.
const SLOW_FRAME_MS: f64 = 16.0;

/// A hitch: a frame interval more than twice the median of the
/// [`HITCH_WINDOW`] frames before it and at least [`HITCH_MIN_MS`] (one
/// 165 Hz refresh) above it.
const HITCH_WINDOW: usize = 30;
const HITCH_MIN_MS: f64 = 6.0;

/// The hitches among `intervals` (ms, in frame order).
fn hitches(intervals: &[f64]) -> u64 {
    let mut n = 0;
    let mut w = [0.0; HITCH_WINDOW];
    for (i, &x) in intervals.iter().enumerate().skip(HITCH_WINDOW) {
        w.copy_from_slice(&intervals[i - HITCH_WINDOW..i]);
        w.sort_unstable_by(f64::total_cmp);
        let m = (w[HITCH_WINDOW / 2 - 1] + w[HITCH_WINDOW / 2]) / 2.0;
        n += (x > 2.0 * m && x >= m + HITCH_MIN_MS) as u64;
    }
    n
}

/// Frames around a frame whose median horizontal eye speed
/// [`uneven_steps`] holds its step against.
const EVEN_WINDOW: usize = 31;

/// The frames whose eye moved under half or over 1.5 times the median horizontal
/// speed of the [`EVEN_WINDOW`] frames around them times their interval (a walk's
/// uneven steps); frames where that median is under 0.2 m/s (the eye barely
/// moving) are not counted.
fn uneven_steps(rows: &[FrameRow]) -> (u64, u64) {
    let steps: Vec<(f64, f64)> = rows
        .windows(2)
        .map(|w| {
            let d = (w[1].eye - w[0].eye).with_y(0.0).length();
            let dt = (w[1].interval / 1000.0).max(1e-6);
            (d, d / dt)
        })
        .collect();
    let (mut slow, mut fast) = (0, 0);
    let mut window = Vec::with_capacity(EVEN_WINDOW);
    for (k, (w, &(d, _))) in rows.windows(2).zip(&steps).enumerate() {
        let lo = k.saturating_sub(EVEN_WINDOW / 2);
        let hi = (k + EVEN_WINDOW / 2 + 1).min(steps.len());
        window.clear();
        window.extend(steps[lo..hi].iter().map(|s| s.1));
        window.sort_unstable_by(f64::total_cmp);
        let median = window[window.len() / 2];
        if median < 0.2 {
            continue;
        }
        let want = median * w[1].interval / 1000.0;
        slow += (d < 0.5 * want) as u64;
        fast += (d > 1.5 * want) as u64;
    }
    (slow, fast)
}

/// One frame's measurements.
#[derive(Debug, Clone, Copy)]
pub(crate) struct FrameSample<'a> {
    /// Time since the previous frame started (ms).
    pub interval_ms: f64,
    /// CPU time of the frame by stage.
    pub cpu: &'a CpuStages,
    /// Time spent at the frame's start waiting for the GPU to finish the
    /// frame [`crate::gfx::FRAMES_AHEAD`] back (ms).
    pub pace_ms: f32,
    /// Time spent waiting for a swapchain image (ms).
    pub acquire_ms: f32,
    /// From the swapchain image to the overlay (ms): the render call,
    /// whose upload and encode are in `cpu`, and the frame's presentation
    /// inputs.
    pub render_ms: f32,
    /// Time between the last frame's bench record and this frame's start
    /// (ms): the event loop and anything off the frame.
    pub outside_ms: f32,
    /// Streamer state after this frame's update.
    pub stream: &'a StreamerStats,
    /// Renderer state after this frame.
    pub render: &'a RendererStats,
    /// Drawn without the world: a step held it.
    pub held: bool,
    /// The ticks run since the last frame, if any: their milliseconds.
    pub tick_ms: Option<f32>,
    /// The camera after the frame's steps (world metres).
    pub eye: glam::DVec3,
    /// Its yaw (radians).
    pub yaw: f32,
    /// The world's steps run since the last frame.
    pub steps: u32,
    /// The longest one of those steps started after it was due (ms).
    pub late_ms: f32,
}

/// Accumulated flight statistics.
#[derive(Debug, Default)]
pub(crate) struct FlightBench {
    start: Option<Instant>,
    frames: u64,
    interval: Series,
    cpu: Series,
    stages: [Series; 8],
    pace: Series,
    acquire: Series,
    gpu: Series,
    passes: Vec<Series>,
    slow_intervals: u64,
    slow_cpu: u64,
    budget_hit_frames: u64,
    /// Budget hits after the windows were first fully loaded (steady
    /// streaming, without the initial fill).
    budget_hit_frames_steady: u64,
    max_queue: usize,
    max_queue_steady: usize,
    upload_writes: Series,
    upload_kb: Series,
    deferred_frames: u64,
    /// Frames drawn without the world.
    held_frames: u64,
    /// The ticks' milliseconds.
    tick: Series,
    /// How late the steps started (ms), a frame's worst.
    late: Series,
    /// GPU samples drained from the renderer this frame (reused).
    gpu_samples: Vec<GpuSample>,
    untimed_at_start: Option<u64>,
    untimed_frames: u64,
    adapter: String,
    inserted_at_start: Option<u64>,
    inserted_total: u64,
    generated_total: u64,
    fully_loaded_at: Option<f64>,
    /// Every frame after the warm-up, for `--bench-frames`.
    rows: Vec<FrameRow>,
    /// Every GPU sample after the warm-up, joined to its frame's row in
    /// `--bench-frames`.
    frame_gpu: Vec<GpuSample>,
    /// The main thread's scheduler times at the last record.
    sched: Option<[u64; 2]>,
}

/// The calling thread's time on a CPU and waiting to run, ns (Linux
/// `schedstat`; `None` elsewhere): the bench tells a slow frame's work
/// from the main thread waiting for a core.
fn thread_sched() -> Option<[u64; 2]> {
    let s = std::fs::read_to_string("/proc/thread-self/schedstat").ok()?;
    let mut it = s.split_whitespace().map(|v| v.parse::<u64>().ok());
    Some([it.next()??, it.next()??])
}

/// One frame of `--bench-frames` (interactive).
#[derive(Debug, Clone, Copy)]
struct FrameRow {
    /// The renderer's frame number ([`GpuSample::frame`]).
    frame: u64,
    t: f64,
    interval: f64,
    cpu: CpuStages,
    pace: f32,
    acquire: f32,
    render: f32,
    outside: f32,
    /// The main thread's time on a CPU and waiting for one since the last
    /// frame (ms).
    run: f64,
    wait: f64,
    gpu: f32,
    inserted: u64,
    upload_writes: u32,
    upload_kb: f64,
    /// The renderer's upload stages and light rescan.
    stages: lithium_render::UploadStages,
    light_scan: lithium_render::lights::ScanCounts,
    held: bool,
    tick: Option<f32>,
    eye: glam::DVec3,
    yaw: f32,
    steps: u32,
    late_ms: f32,
}

impl FlightBench {
    /// Record one frame; drains every GPU sample the renderer collected
    /// since the last frame (readbacks land a few frames late, sometimes
    /// two at once).
    pub(crate) fn record(&mut self, f: &FrameSample<'_>, renderer: &mut Renderer) {
        if self.start.is_none() {
            self.adapter = renderer.ctx().adapter_summary();
        }
        renderer.drain_gpu_samples(&mut self.gpu_samples);
        let start = *self.start.get_or_insert_with(Instant::now);
        let t = start.elapsed().as_secs_f64();
        self.frames += 1;
        let s = f.stream;
        self.inserted_at_start.get_or_insert(s.inserted_total);
        self.inserted_total = s.inserted_total;
        self.generated_total = s.generated_total;
        self.max_queue = self.max_queue.max(s.queued + s.in_flight + s.ready);
        self.budget_hit_frames += s.insert_budget_hit as u64;
        if self.fully_loaded_at.is_none() && s.fully_loaded() {
            self.fully_loaded_at = Some(t);
        }
        if self.fully_loaded_at.is_some() {
            self.budget_hit_frames_steady += s.insert_budget_hit as u64;
            self.max_queue_steady = self.max_queue_steady.max(s.queued + s.in_flight + s.ready);
        }
        let u = f.render.upload;
        if u.writes > 0 {
            self.upload_writes.push(u.writes as f64);
            self.upload_kb.push(u.bytes as f64 / 1024.0);
        }
        self.deferred_frames += (u.pending_bricks + u.pending_chunks > 0) as u64;
        if t < WARMUP_S {
            return;
        }
        let untimed_at_start = *self.untimed_at_start.get_or_insert(f.render.untimed_frames);
        self.untimed_frames = f.render.untimed_frames - untimed_at_start;
        if self.passes.is_empty() {
            self.passes = vec![Series::default(); PASS_NAMES.len()];
        }
        self.frame_gpu.extend_from_slice(&self.gpu_samples);
        for g in &self.gpu_samples {
            for (series, ms) in self.passes.iter_mut().zip(g.pass_ms) {
                if let Some(ms) = ms {
                    series.push(ms as f64);
                }
            }
            if let Some(gpu) = g.total_ms {
                self.gpu.push(gpu as f64);
                if gpu as f64 > SLOW_FRAME_MS {
                    log::debug!(
                        "bench: slow GPU frame at {t:.2} s: {gpu:.1} ms ({:?}), stream queued {} loaded {:?}",
                        g.pass_ms,
                        s.queued + s.in_flight + s.ready,
                        &s.per_level_loaded[..s.level_count]
                    );
                }
            }
        }
        let cpu = f.cpu.total() as f64;
        let sched = thread_sched();
        let [run, wait] = match (sched, std::mem::replace(&mut self.sched, sched)) {
            (Some(n), Some(o)) => [0, 1].map(|i| n[i].saturating_sub(o[i]) as f64 / 1e6),
            _ => [0.0; 2],
        };
        self.rows.push(FrameRow {
            frame: renderer.gpu_frame(),
            t,
            interval: f.interval_ms,
            cpu: *f.cpu,
            pace: f.pace_ms,
            acquire: f.acquire_ms,
            render: f.render_ms,
            outside: f.outside_ms,
            run,
            wait,
            gpu: f.render.gpu_last.total_ms.unwrap_or(0.0),
            inserted: s.inserted_total,
            upload_writes: u.writes,
            upload_kb: u.bytes as f64 / 1024.0,
            stages: f.render.cpu_upload_stages,
            light_scan: f.render.light_scan,
            held: f.held,
            tick: f.tick_ms,
            eye: f.eye,
            yaw: f.yaw,
            steps: f.steps,
            late_ms: f.late_ms,
        });
        self.held_frames += f.held as u64;
        if let Some(tick) = f.tick_ms {
            self.tick.push(tick as f64);
        }
        if f.steps > 0 {
            self.late.push(f.late_ms as f64);
        }
        self.interval.push(f.interval_ms);
        self.cpu.push(cpu);
        for (series, ms) in self.stages.iter_mut().zip(f.cpu.values()) {
            series.push(ms as f64);
        }
        self.pace.push(f.pace_ms as f64);
        self.acquire.push(f.acquire_ms as f64);
        self.slow_intervals += (f.interval_ms > SLOW_FRAME_MS) as u64;
        if f.interval_ms > SLOW_FRAME_MS {
            log::debug!(
                "bench: slow frame interval at {t:.2} s: {:.1} ms, CPU {cpu:.2} ms {:?}, last GPU {:?}",
                f.interval_ms,
                f.cpu,
                f.render.gpu_last.pass_ms
            );
        }
        self.slow_cpu += (cpu > SLOW_FRAME_MS) as u64;
    }

    /// Write every measured frame (`--bench-frames`): time, interval, CPU
    /// total and stages, the pacing wait for the GPU, swapchain wait, the render call and the time
    /// outside the frame, the main thread's time on a CPU and waiting for
    /// one, the last GPU total, chunks
    /// inserted and the upload's writes and KB, whether the frame was held,
    /// the tick it landed and the camera; then the frame's own GPU
    /// sample: its total, the GPU time since the last timed frame's end
    /// (uploads, the overlay, idle) and its passes over 0.5 ms.
    pub(crate) fn write_frames(&self, path: &std::path::Path) -> anyhow::Result<()> {
        use std::fmt::Write as _;
        let mut out = String::from("t,interval,cpu");
        for name in CpuStages::NAMES {
            let _ = write!(out, ",{name}");
        }
        out.push_str(
            ",pace,acquire,render,outside,main run,main wait,gpu,inserted,upload writes,upload KB,frame,upload world,upload emitters,light scan,light list,upload cache,cache dirty,cache park,park wait,light chunks,light voxel scans,light lights,held,tick,eye x,eye y,eye z,yaw,world steps,step late,frame gpu,gpu gap,gpu passes\n",
        );
        let by_frame: std::collections::BTreeMap<u64, &GpuSample> =
            self.frame_gpu.iter().map(|g| (g.frame, g)).collect();
        let mut last = None;
        for r in &self.rows {
            let _ = write!(out, "{:.4},{:.4},{:.4}", r.t, r.interval, r.cpu.total());
            for v in r.cpu.values() {
                let _ = write!(out, ",{v:.4}");
            }
            let inserted = r.inserted - last.unwrap_or(r.inserted);
            last = Some(r.inserted);
            let _ = write!(
                out,
                ",{:.4},{:.4},{:.4},{:.4},{:.4},{:.4},{:.4},{inserted},{},{:.1},{}",
                r.pace,
                r.acquire,
                r.render,
                r.outside,
                r.run,
                r.wait,
                r.gpu,
                r.upload_writes,
                r.upload_kb,
                r.frame
            );
            let st = r.stages;
            let _ = write!(
                out,
                ",{:.4},{:.4},{:.4},{:.4},{:.4},{:.4},{:.4},{:.4}",
                st.world_ms,
                st.emitters_ms,
                st.light_scan_ms,
                st.light_list_ms,
                st.cache_ms,
                st.cache_dirty_ms,
                st.cache_park_ms,
                st.park_wait_ms
            );
            let ls = r.light_scan;
            let _ = write!(out, ",{},{},{}", ls.chunks, ls.voxel_scans, ls.lights);
            let _ = match r.tick {
                Some(tick) => write!(out, ",{},{tick:.4}", r.held as u8),
                None => write!(out, ",{},", r.held as u8),
            };
            let _ = write!(
                out,
                ",{:.4},{:.4},{:.4},{:.5},{},{:.3}",
                r.eye.x, r.eye.y, r.eye.z, r.yaw, r.steps, r.late_ms
            );
            let Some(g) = by_frame.get(&r.frame) else {
                out.push_str(",,,\n");
                continue;
            };
            let gap = by_frame
                .range(..r.frame)
                .next_back()
                .and_then(|(_, p)| Some(g.span_ns?.0 as f64 - p.span_ns?.1 as f64));
            let mut passes: Vec<(usize, f32)> = (0..PASS_NAMES.len())
                .filter_map(|p| Some((p, g.pass_ms[p]?)).filter(|&(_, ms)| ms >= 0.5))
                .collect();
            passes.sort_by(|a, b| b.1.total_cmp(&a.1));
            let _ = write!(out, ",{:.4},", g.total_ms.unwrap_or(0.0));
            if let Some(gap) = gap {
                let _ = write!(out, "{:.4}", gap / 1e6);
            }
            out.push(',');
            for (i, (p, ms)) in passes.into_iter().enumerate() {
                let sep = if i > 0 { " " } else { "" };
                let _ = write!(out, "{sep}{}={ms:.2}", PASS_NAMES[p]);
            }
            out.push('\n');
        }
        std::fs::write(path, out)?;
        Ok(())
    }

    /// The summary: frame interval, CPU stages and GPU passes with
    /// percentiles, streaming and upload counters as metadata.
    pub(crate) fn report(&self, args: &RenderArgs, flown_m: f64) -> Report {
        let secs = self
            .start
            .map_or(0.0, |s| s.elapsed().as_secs_f64())
            .max(1e-6);
        let mut r = Report::new(format!(
            "flight bench: {:.1} s, {} frames ({:.0} fps), {:.0} m flown; statistics exclude the first {WARMUP_S} s",
            secs,
            self.frames,
            self.frames as f64 / secs,
            flown_m
        ));
        r.meta("mode", "interactive");
        r.meta("gpu", self.adapter.as_str());
        r.meta("size", format!("{}x{}", args.size.x, args.size.y));
        r.meta("seconds", secs);
        r.meta("frames", self.frames as f64);
        r.meta("flown_m", flown_m);
        r.meta("frames_over_16ms", self.slow_intervals as f64);
        let intervals: Vec<f64> = self.rows.iter().map(|r| r.interval).collect();
        r.meta("hitches", hitches(&intervals) as f64);
        r.meta("cpu_frames_over_16ms", self.slow_cpu as f64);
        r.meta(
            "chunks_inserted",
            (self.inserted_total - self.inserted_at_start.unwrap_or(0)) as f64,
        );
        r.meta("chunks_generated", self.generated_total as f64);
        r.meta("max_queue_depth", self.max_queue as f64);
        r.meta("insert_budget_hit_frames", self.budget_hit_frames as f64);
        if let Some(t) = self.fully_loaded_at {
            r.meta("fully_loaded_after_s", t);
            r.meta(
                "budget_hit_frames_after_fill",
                self.budget_hit_frames_steady as f64,
            );
            r.meta("max_queue_depth_after_fill", self.max_queue_steady as f64);
        }
        r.meta("upload_deferred_frames", self.deferred_frames as f64);
        r.meta("held_frames", self.held_frames as f64);
        let span = match (self.rows.first(), self.rows.last()) {
            (Some(a), Some(b)) if b.t > a.t => b.t - a.t,
            _ => 0.0,
        };
        if span > 0.0 {
            let world: u64 = self.rows.iter().skip(1).map(|r| r.steps as u64).sum();
            let rate = world as f64 / span;
            r.meta("world_steps_per_s", rate);
            r.meta(
                "sim_ticks_per_s",
                rate / lithium_core::clock::STEPS_PER_TICK as f64,
            );
        }
        let (slow, fast) = uneven_steps(&self.rows);
        r.meta("eye_steps_under_half", slow as f64);
        r.meta("eye_steps_over_1_5x", fast as f64);
        // Frames whose GPU time is missing: every timestamp readback was
        // still in flight (the GPU was behind), so they were not timed.
        r.meta("gpu_untimed_frames", self.untimed_frames as f64);
        r.row("frame ms", "interval", &self.interval);
        r.row("frame ms", "cpu", &self.cpu);
        r.row("frame ms", "gpu", &self.gpu);
        r.row("frame ms", "gpu pace wait", &self.pace);
        r.row("frame ms", "swapchain wait", &self.acquire);
        for (name, series) in CpuStages::NAMES.iter().zip(&self.stages) {
            r.row("cpu ms", name, series);
        }
        for (i, (name, series)) in PASS_NAMES.iter().zip(&self.passes).enumerate() {
            if !crate::report::split_row_empty(i, series) {
                r.row("gpu ms", name, series);
            }
        }
        r.row("sim tick ms", "tick", &self.tick);
        r.row("sim tick ms", "step started late", &self.late);
        r.row("upload", "write calls", &self.upload_writes);
        r.row("upload", "KB", &self.upload_kb);
        r
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A hitch stands out from the frames before it by both rules: twice
    /// their median and a 165 Hz refresh above it.
    #[test]
    fn hitches_need_twice_the_median_and_a_refresh_more() {
        let mut v = vec![4.0; 40];
        v[35] = 8.5; // twice the median, under 6 ms above it
        assert_eq!(hitches(&v), 0);
        v[35] = 10.5;
        assert_eq!(hitches(&v), 1);
        let mut slow = vec![20.0; 40];
        slow[35] = 30.0; // 10 ms above, under twice
        assert_eq!(hitches(&slow), 0);
        assert_eq!(hitches(&v[..30]), 0, "no frame has 30 before it");
    }
}
