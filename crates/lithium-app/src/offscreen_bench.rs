//! `--offscreen --bench`: per-frame GPU pass times (every frame waits for
//! the GPU, so each frame is timed), CPU upload/encode/streaming times and
//! the primary-ray iteration distribution of the last frame, as a
//! [`Report`] (mean, p50, p99, max; `--bench-json` writes it as JSON).

use std::time::Instant;

use lithium_render::timing::PASS_NAMES;
use lithium_render::{Camera, GpuSample, Renderer};
use lithium_stream::StreamerStats;

use crate::cli::RenderArgs;
use crate::report::{Report, Series};

/// Collects one offscreen benchmark.
#[derive(Debug, Default)]
pub(crate) struct OffscreenBench {
    passes: Vec<Series>,
    gpu: Series,
    wall: Series,
    upload: Series,
    /// The upload's stages ([`lithium_render::UploadStages`]): world,
    /// sway, accel, emitters and of them the light scan (and of it the
    /// torch merge) and list, then the world reads and the light pages
    /// (and of them the changed-brick set and the RAM store).
    upload_stages: [Series; 12],
    encode: Series,
    streaming: Series,
    /// World upload per frame (MiB) and live bricks after it: the upload
    /// rate and the pool's high-water mark of a `--fly` flight.
    upload_mib: Series,
    /// The world upload's `write_buffer` calls per frame.
    upload_writes: Series,
    bricks: Series,
    /// Streaming requests queued, in flight or ready (`--fly`): whether
    /// the windows keep up with the flight.
    backlog: Series,
    /// Chunks generated, at the last streamed frame.
    generated: u64,
    /// The water parked at the loaded window's edge, voxels, per frame
    /// (`--live-sim`).
    water_parked: Series,
    /// Objects per frame (`--live-sim`): live, awake and parked.
    objects: [Series; 3],
    /// The first and last frame's simulation totals (`--live-sim`).
    sim: Option<(SimFrame, SimFrame)>,
    /// Propagation per frame (`--live-sim`): coarse bricks written (each
    /// uploaded and noted for the light store); the renderer's changed
    /// bricks (the light store's and radiance cache's invalidations) and
    /// bricks uploaded; frames whose changed bricks were too many to
    /// list.
    coarse_written: Series,
    changed: Series,
    changed_overflow: u64,
    bricks_uploaded: Series,
    /// Ray-query structures: cells rebuilt, cells waiting and the CPU
    /// update per frame.
    rq_cells: Series,
    rq_pending: Series,
    rq_cpu: Series,
    /// Per measured frame: the CPU columns of `--bench-frames` (wall,
    /// session update, water presentation, its uploads).
    cpu_frames: Vec<CpuFrame>,
    /// GPU samples drained from the renderer (reused every frame).
    gpu_samples: Vec<GpuSample>,
    frame_start: Option<Instant>,
    /// CPU ms from the frame's start to its submit (before the GPU wait).
    submitted_ms: f32,
    /// The frame's bench probes (the `--edits-at` watches), ms: taken off
    /// its CPU and wall times.
    probe_ms: f32,
}

/// The simulation after a measured frame (`--live-sim`): whether its
/// ticks kept up with the frames.
#[derive(Debug, Default, Clone, Copy)]
pub(crate) struct SimFrame {
    /// Ticks run since the start, and the tick the clock is at.
    pub(crate) ticks: u64,
    /// Clock steps per tick.
    pub(crate) steps_per_tick: u64,
    /// What propagation wrote since the world was made.
    pub(crate) propagation: lithium_core::propagate::PropagationStats,
    /// Live, awake and parked objects.
    pub(crate) objects: [u32; 3],
    /// Fill parked at the loaded window's edge.
    pub(crate) water_parked: i64,
    /// Moving water presentations so far clipped to the window.
    pub(crate) water_clipped: u64,
    /// The most height pages, fall pages and fall pages of one brick a
    /// snapshot asked for so far.
    pub(crate) water_pages: [usize; 3],
}

/// One measured frame's CPU columns in `--bench-frames`.
#[derive(Debug, Default, Clone, Copy)]
pub(crate) struct CpuFrame {
    /// Session update (the simulation tick when one ran), ms.
    pub(crate) update_ms: f32,
    /// The app's water presentation (`crate::water::present`), ms.
    pub(crate) present_ms: f32,
    /// The simulation's moving-water presentation inside it, ms.
    pub(crate) water_present_ms: f32,
    /// Water bytes uploaded by the frame: voxel pages, spray.
    pub(crate) upload: (u64, u64),
    /// Simulation ticks the session update ran, and their ms.
    pub(crate) ticks: u32,
    pub(crate) sim_ms: f32,
    /// The last of those ticks' parts (zero without a tick).
    pub(crate) ticked: TickedFrame,
    /// CPU work from the frame's start to its submit, ms: what the main
    /// thread costs when the GPU runs alongside, as in play.
    pub(crate) cpu_ms: f32,
    /// The streamer's update, ms (`--fly`, `--live-sim`).
    pub(crate) stream_ms: f32,
    /// The bench's own probes, ms (taken off `cpu_ms` and the wall).
    pub(crate) probe_ms: f32,
    /// The renderer's upload and its stages, and its encode, ms.
    pub(crate) upload_ms: f32,
    pub(crate) upload_stages: lithium_render::UploadStages,
    pub(crate) encode_ms: f32,
}

/// The parts of a frame's (last) simulation tick (the water play-feel
/// bench's columns).
#[derive(Debug, Default, Clone, Copy)]
pub(crate) struct TickedFrame {
    /// The water's tick (`lithium_sim::SimStats::water_ms`).
    pub(crate) water_ms: f32,
    /// Of it, the water core's tick.
    pub(crate) core_ms: f32,
}

impl TickedFrame {
    /// The last tick's parts of `sim`, if it ticked this frame.
    pub(crate) fn of(sim: Option<&lithium_sim::Simulation>) -> Self {
        sim.map_or_else(Self::default, |s| Self {
            water_ms: s.stats().water_ms,
            core_ms: s.water().core().stats().tick_ms,
        })
    }
}

impl OffscreenBench {
    /// Call right before rendering a measured frame.
    pub(crate) fn begin_frame(&mut self) {
        self.frame_start = Some(Instant::now());
        self.submitted_ms = 0.0;
        self.probe_ms = 0.0;
    }

    /// The measured frame spent `ms` in a bench probe (not play).
    pub(crate) fn note_probe(&mut self, ms: f32) {
        self.probe_ms += ms;
    }

    /// Call right after a measured frame was submitted, before waiting
    /// for the GPU.
    pub(crate) fn mark_submitted(&mut self) {
        if let Some(t) = self.frame_start {
            self.submitted_ms = t.elapsed().as_secs_f32() * 1000.0 - self.probe_ms;
        }
    }

    /// Call after a measured frame was rendered and waited for (its
    /// timestamps polled); `stream` when the frame streamed (`--fly`),
    /// `bricks` the world's live bricks. Takes every GPU sample the
    /// renderer collected (one per frame).
    pub(crate) fn end_frame(
        &mut self,
        renderer: &mut Renderer,
        stream: Option<&StreamerStats>,
        bricks: u32,
        mut cpu: CpuFrame,
        sim: Option<SimFrame>,
    ) {
        cpu.cpu_ms = self.submitted_ms;
        cpu.probe_ms = self.probe_ms;
        let rs = renderer.stats();
        cpu.upload_ms = rs.cpu_upload_ms;
        cpu.upload_stages = rs.cpu_upload_stages;
        cpu.encode_ms = rs.cpu_encode_ms;
        cpu.stream_ms = stream.map_or(0.0, |st| st.update_ms);
        if let Some(f) = sim {
            self.water_parked
                .push(f.water_parked as f64 / lithium_sim::water::FILL as f64);
            for (s, n) in self.objects.iter_mut().zip(f.objects) {
                s.push(n as f64);
            }
            let (first, prev) = self.sim.unwrap_or((f, f));
            let (p, q) = (&f.propagation, &prev.propagation);
            self.coarse_written
                .push((p.coarse_written - q.coarse_written) as f64);
            self.sim = Some((first, f));
        }
        if let Some(t) = self.frame_start.take() {
            self.wall
                .push(t.elapsed().as_secs_f64() * 1000.0 - self.probe_ms as f64);
        }
        self.cpu_frames.push(cpu);
        let s = renderer.stats();
        if s.changed_bricks == u32::MAX {
            self.changed_overflow += 1;
        } else {
            self.changed.push(s.changed_bricks as f64);
        }
        self.bricks_uploaded.push(s.upload.bricks as f64);
        self.upload.push(s.cpu_upload_ms as f64);
        let st = s.cpu_upload_stages;
        for (series, ms) in self.upload_stages.iter_mut().zip([
            st.world_ms,
            st.sway_ms,
            st.accel_ms,
            st.emitters_ms,
            st.light_scan_ms,
            st.light_merge_ms,
            st.light_list_ms,
            st.reads_ms,
            st.cache_ms,
            st.cache_dirty_ms,
            st.cache_park_ms,
            st.park_wait_ms,
        ]) {
            series.push(ms as f64);
        }
        self.encode.push(s.cpu_encode_ms as f64);
        if let Some(st) = stream {
            self.streaming.push(st.update_ms as f64);
            self.generated = st.generated_total;
            self.backlog
                .push((st.queued + st.in_flight + st.ready) as f64);
        }
        self.upload_mib
            .push(s.upload.bytes as f64 / lithium_core::stats::MIB);
        self.upload_writes.push(s.upload.writes as f64);
        self.bricks.push(bricks as f64);
        if let Some(a) = renderer.accel().map(|a| a.stats()) {
            self.rq_cells.push(a.cells as f64);
            self.rq_pending.push(a.pending as f64);
            self.rq_cpu.push(a.cpu_ms as f64);
        }
        if !s.timestamps {
            return;
        }
        renderer.drain_gpu_samples(&mut self.gpu_samples);
        if self.passes.is_empty() {
            self.passes = vec![Series::default(); PASS_NAMES.len()];
        }
        for g in &self.gpu_samples {
            for (series, ms) in self.passes.iter_mut().zip(g.pass_ms) {
                if let Some(ms) = ms {
                    series.push(ms as f64);
                }
            }
            if let Some(ms) = g.total_ms {
                self.gpu.push(ms as f64);
            }
        }
    }

    /// Write the measured frames' GPU times as CSV to `path`: one row per
    /// frame, the total and every pass, then its [`CpuFrame`] columns
    /// (`--bench-frames`; a spike after a
    /// sun step or a history reset shows here, not in the percentiles).
    pub(crate) fn write_frames(&self, path: &std::path::Path) -> anyhow::Result<()> {
        use std::fmt::Write as _;
        let mut out = String::from("frame,total");
        for name in PASS_NAMES {
            let _ = write!(out, ",{name}");
        }
        out.push_str(",cpu wall,cpu update,cpu present,cpu water present,water voxel bytes,water spray bytes,cpu submit,cpu streaming,ticks,sim tick,water tick,water core tick,bench probe,upload,upload world,upload sway,upload accel,upload emitters,light scan,light merge,light list,upload reads,upload cache,cache dirty,cache park,park wait,encode\n");
        for (i, total) in self.gpu.samples().iter().enumerate() {
            let _ = write!(out, "{i},{total:.4}");
            for p in &self.passes {
                let _ = write!(out, ",{:.4}", p.samples().get(i).copied().unwrap_or(0.0));
            }
            let c = self.cpu_frames.get(i).copied().unwrap_or_default();
            let wall = self.wall.samples().get(i).copied().unwrap_or(0.0);
            let _ = writeln!(
                out,
                ",{wall:.4},{:.4},{:.4},{:.4},{},{},{:.4},{:.4},{},{:.4},{:.4},{:.4},{:.4},{:.4},{:.4},{:.4},{:.4},{:.4},{:.4},{:.4},{:.4},{:.4},{:.4},{:.4},{:.4},{:.4},{:.4}",
                c.update_ms,
                c.present_ms,
                c.water_present_ms,
                c.upload.0,
                c.upload.1,
                c.cpu_ms,
                c.stream_ms,
                c.ticks,
                c.sim_ms,
                c.ticked.water_ms,
                c.ticked.core_ms,
                c.probe_ms,
                c.upload_ms,
                c.upload_stages.world_ms,
                c.upload_stages.sway_ms,
                c.upload_stages.accel_ms,
                c.upload_stages.emitters_ms,
                c.upload_stages.light_scan_ms,
                c.upload_stages.light_merge_ms,
                c.upload_stages.light_list_ms,
                c.upload_stages.reads_ms,
                c.upload_stages.cache_ms,
                c.upload_stages.cache_dirty_ms,
                c.upload_stages.cache_park_ms,
                c.upload_stages.park_wait_ms,
                c.encode_ms
            );
        }
        std::fs::write(path, out)?;
        Ok(())
    }

    /// The report; reads back the last frame's primary iterations.
    pub(crate) fn report(
        &self,
        renderer: &Renderer,
        args: &RenderArgs,
        camera: &Camera,
        warmup: u32,
    ) -> Report {
        let s = renderer.stats();
        let mut r = Report::new(format!(
            "bench: {}x{} (internal {}x{}), {} frames after {} warm-up, camera {:.2} yaw {:.1} pitch {:.1}",
            s.output_size.x,
            s.output_size.y,
            s.internal_size.x,
            s.internal_size.y,
            self.wall.len(),
            warmup,
            camera.position,
            camera.yaw.to_degrees(),
            camera.pitch.to_degrees()
        ));
        r.meta("mode", "offscreen");
        r.meta("gpu", renderer.ctx().adapter_summary());
        r.meta(
            "preset",
            args.preset
                .as_deref()
                .unwrap_or(crate::settings::DEFAULT_PRESET),
        );
        r.meta("size", format!("{}x{}", s.output_size.x, s.output_size.y));
        r.meta(
            "internal_size",
            format!("{}x{}", s.internal_size.x, s.internal_size.y),
        );
        r.meta("frames", self.wall.len() as f64);
        r.meta("warmup", warmup as f64);
        let p = camera.position;
        r.meta(
            "camera",
            format!(
                "{:.2},{:.2},{:.2},{:.1},{:.1}",
                p.x,
                p.y,
                p.z,
                camera.yaw.to_degrees(),
                camera.pitch.to_degrees()
            ),
        );
        if let Some(v) = args.fly {
            r.meta("fly", format!("{},{},{}", v.x, v.y, v.z));
        }
        r.meta("trace", renderer.ctx().trace_backends.summary());
        // GPU-only slots of the empty bricks swayed foliage moves into, at
        // the end of the run.
        r.meta(
            "sway_receivers",
            renderer.gpu_world().sway_receivers() as f64,
        );
        r.meta(
            "sway_receivers_short",
            renderer.gpu_world().sway_receivers_short() as f64,
        );
        let (spray, cap) = renderer.water_spray_stats();
        if spray.spawned > 0 {
            // Whether a fall fills the GPU spray's ring.
            r.meta(
                "water_spray",
                format!(
                    "ring {cap}, spawned {}, cut by the frame cap {}, overwrote maybe-live {}, peak maybe-live {}",
                    spray.spawned, spray.cut, spray.overwritten, spray.peak_alive
                ),
            );
        }
        r.meta("timestamps", if s.timestamps { "yes" } else { "no" });
        if s.timestamps && !renderer.ctx().render_pass_timestamps_reliable() {
            r.meta(
                "gpu_untimed",
                "composite (render-pass timestamps are unreliable on this backend; total excludes it)",
            );
        }
        for (i, (name, series)) in PASS_NAMES.iter().zip(&self.passes).enumerate() {
            if !crate::report::split_row_empty(i, series) {
                r.row("gpu ms", name, series);
            }
        }
        r.row("gpu ms", "total", &self.gpu);
        r.row("cpu ms", "upload", &self.upload);
        for (name, series) in [
            "upload: world",
            "upload: sway",
            "upload: accel",
            "upload: emitters",
            "  of it light scan",
            "    of it torch merge",
            "  of it light list",
            "upload: world reads",
            "upload: light pages",
            "  of it changed set",
            "  of it RAM store",
            "    of it readback wait",
        ]
        .iter()
        .zip(&self.upload_stages)
        {
            r.row("cpu ms", name, series);
        }
        r.row("cpu ms", "encode", &self.encode);
        r.row("cpu ms", "streaming", &self.streaming);
        r.row("cpu ms", "wall (sync)", &self.wall);
        r.row("world", "upload MiB", &self.upload_mib);
        r.row("world", "upload writes", &self.upload_writes);
        r.row("world", "bricks", &self.bricks);
        if !self.backlog.all_zero() {
            r.row("world", "stream backlog", &self.backlog);
        }
        if self.generated > 0 {
            r.meta("chunks_generated", self.generated as f64);
        }
        if let Some((first, last)) = self.sim {
            // Over the measured frames (the first one's own tick counted
            // from the state before it is not known: from its end on).
            let frames = self.water_parked.len().saturating_sub(1) as u64;
            let ideal = frames * lithium_core::clock::STEPS_PER_SECOND as u64
                / 60
                / last.steps_per_tick.max(1);
            r.meta("sim_ticks", (last.ticks - first.ticks) as f64);
            r.meta("sim_ticks_ideal", ideal as f64);
            r.meta(
                "water_draw_clipped",
                (last.water_clipped - first.water_clipped) as f64,
            );
            let names = [
                "water_height_pages_peak",
                "water_fall_pages_peak",
                "water_fall_chain_peak",
            ];
            for (name, n) in names.iter().zip(last.water_pages) {
                r.meta(name, n as f64);
            }
            r.row("sim", "water parked voxels", &self.water_parked);
            let names = ["live", "awake", "parked"];
            for (name, s) in names.iter().zip(&self.objects) {
                r.row("objects", name, s);
            }
            // Propagation over the measured frames: divide by sim_ticks
            // for per tick.
            let (p, q) = (&last.propagation, &first.propagation);
            r.meta(
                "propagation_coarse_written",
                (p.coarse_written - q.coarse_written) as f64,
            );
            r.row("sim", "coarse bricks written", &self.coarse_written);
            r.row("world", "changed bricks", &self.changed);
            r.row("world", "bricks uploaded", &self.bricks_uploaded);
            r.meta(
                "changed_bricks_overflow_frames",
                self.changed_overflow as f64,
            );
        }
        if renderer.accel().is_some() {
            r.row("cpu ms", "rq update", &self.rq_cpu);
            r.row("rq cells", "rebuilt", &self.rq_cells);
            r.row("rq cells", "pending", &self.rq_pending);
        }
        match renderer.read_iterations() {
            Ok(its) => {
                let mut series = Series::default();
                for v in its {
                    series.push(v as f64);
                }
                r.row("primary iterations", "per pixel", &series);
            }
            Err(e) => log::warn!("iteration readback: {e}"),
        }
        r
    }
}
