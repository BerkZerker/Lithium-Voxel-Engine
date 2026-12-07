//! The egui overlay (F1): timings, world stats and render settings
//! (ARCHITECTURE §9), plus the separate "Controls" pane (`controls.rs`).

use lithium_core::object::physics::PhysicsReport;
use lithium_core::stats::MIB;
use lithium_core::{Brick, World};
use lithium_render::{Camera, DebugView, RenderSettings, RendererStats};
use lithium_stream::StreamerStats;

use crate::profile::{CpuStages, FrameHistory};
use crate::settings::LiveSettings;

pub(crate) mod ab;
mod levels;
mod lighting;
mod plot;
mod settings;
mod sky;

/// Toggles the overlay owns.
#[derive(Debug, Clone, Copy)]
pub(crate) struct OverlayState {
    /// Overlay shown (F1).
    pub visible: bool,
    /// Vsync requested (applied by the app when it changes).
    pub vsync: bool,
    /// "Reset lighting history" was clicked; the app takes it and calls
    /// `Renderer::reset_history` once.
    pub reset_history: bool,
    /// A time-of-day change asked for in "Sky and time"; the app takes it
    /// and issues the command.
    pub time_request: Option<crate::sky::TimeRequest>,
}

/// Everything the overlay reads.
pub(crate) struct OverlayInputs<'a> {
    /// Frame interval, CPU and GPU history and CPU stage times.
    pub history: &'a FrameHistory,
    /// Renderer statistics.
    pub stats: RendererStats,
    /// Streaming statistics.
    pub stream: &'a StreamerStats,
    /// The world (pool usage, levels).
    pub world: &'a World,
    /// The camera.
    pub camera: &'a Camera,
    /// The last physics update.
    pub physics: PhysicsReport,
    /// The tick simulation's line (`crate::sim::overlay_line`).
    pub sim: String,
    /// The walking player's feet, while walking.
    pub feet: Option<glam::DVec3>,
    /// The world seed and where it came from.
    pub seed: (u64, &'static str),
}

/// Draw the overlay window.
pub(crate) fn ui(
    ctx: &egui::Context,
    inputs: &OverlayInputs<'_>,
    settings: &mut RenderSettings,
    state: &mut OverlayState,
    machine: &mut LiveSettings,
    wind_drawn: &mut bool,
) {
    egui::Window::new("Lithium")
        .default_pos([12.0, 12.0])
        .default_width(330.0)
        .resizable(false)
        .show(ctx, |ui| {
            let h = inputs.history;
            let ms = h.mean_interval_ms();
            ui.label(format!(
                "{:.0} fps   {:.2} ms/frame (max {:.1} over {} frames)",
                1000.0 / ms.max(0.001),
                ms,
                h.max_interval_ms(),
                h.len()
            ));
            let stages = h.stages();
            let parts: Vec<String> = CpuStages::NAMES
                .iter()
                .zip(stages.values())
                .map(|(n, ms)| format!("{n} {ms:.2}"))
                .collect();
            ui.label(format!(
                "CPU {:.2} ms: {} (+ {:.2} waiting for the swapchain)",
                stages.total(),
                parts.join(" | "),
                h.acquire_ms()
            ));
            let s = &inputs.stats;
            if s.timestamps {
                let passes: Vec<String> = (s.pass_names.iter().zip(s.pass_ms))
                    .zip(s.pass_mean_ms)
                    .map(|((n, ms), mean)| match mean {
                        Some(_) => format!("{n} {ms:.2}"),
                        None => format!("{n} -"),
                    })
                    .collect();
                ui.label(format!(
                    "GPU {:.2} ms: {}",
                    s.gpu_total_ms,
                    passes.join(" | ")
                ));
            } else {
                ui.label("GPU timestamps unavailable");
            }
            plot::ui(ui, h);
            ui.label(format!(
                "output {}x{}, traced {}x{}",
                s.output_size.x, s.output_size.y, s.internal_size.x, s.internal_size.y
            ));
            ui.separator();

            let w = inputs.world;
            ui.label(format!(
                "world seed {} ({}; --seed {} reproduces it)",
                inputs.seed.0, inputs.seed.1, inputs.seed.0
            ));
            ui.label(format!(
                "bricks {} / {} ({:.0} / {:.0} MB)",
                w.bricks.used(),
                w.bricks.capacity(),
                w.bricks.used_bytes() as f64 / MIB,
                w.bricks.capacity() as f64 * size_of::<Brick>() as f64 / MIB
            ));
            ui.label(format!(
                "chunks {} / {} ({:.1} MB)",
                w.chunks.used(),
                w.chunks.capacity(),
                w.chunks.used_bytes() as f64 / MIB
            ));
            let p = &inputs.physics;
            ui.label(format!(
                "objects {} ({} awake, {} traced): physics {:.2} ms, {} steps",
                w.objects.len(),
                p.awake,
                s.objects_traced,
                p.ms,
                p.steps
            ));
            ui.label(&inputs.sim);
            ui.checkbox(wind_drawn, "draw the wind").on_hover_text(
                "gust waves on foliage and the foliage sway; the world's wind still drives fire",
            );
            let st = inputs.stream;
            ui.label(format!(
                "stream: {} queued, {} in flight, {} ready{}",
                st.queued,
                st.in_flight,
                st.ready,
                if st.pool_full { ", POOL FULL" } else { "" }
            ));
            ui.label(format!(
                "  last frame: +{} chunks ({} mixed{}), -{} slots, {:.2} ms",
                st.inserted_last_frame,
                st.inserted_mixed_last_frame,
                if st.insert_budget_hit {
                    ", budget hit"
                } else {
                    ""
                },
                st.evicted_last_frame,
                st.update_ms
            ));
            for (i, l) in w.levels.iter().enumerate().take(st.level_count) {
                ui.label(format!(
                    "  L{i} {:.3} m voxels: {} / {} chunks loaded",
                    l.voxel_size_m(),
                    st.per_level_loaded[i],
                    st.per_level_total[i]
                ));
            }
            let u = s.upload;
            ui.label(format!(
                "upload: {:.1} KB in {} writes ({} bricks, {} chunks, {} tables){}",
                u.bytes as f64 / 1024.0,
                u.writes,
                u.bricks,
                u.chunks,
                u.tables,
                if u.pending_bricks + u.pending_chunks > 0 {
                    format!(", {} deferred", u.pending_bricks + u.pending_chunks)
                } else {
                    String::new()
                }
            ));
            ui.separator();

            egui::ComboBox::from_label("debug view")
                .selected_text(settings.debug_view.name())
                .show_ui(ui, |ui| {
                    for v in DebugView::ALL {
                        ui.selectable_value(&mut settings.debug_view, v, v.name());
                    }
                });
            levels::ui(ui, inputs.world, settings);
            settings::ui(ui, machine, settings);
            ui.checkbox(&mut settings.crosshair, "crosshair");
            if let Some(r) = sky::ui(ui, inputs.world, settings) {
                state.time_request = Some(r);
            }
            state.reset_history |= lighting::ui(ui, settings);
            ui.separator();
            let c = inputs.camera;
            let feet = match inputs.feet {
                Some(f) => format!("  feet y {:.2}", f.y),
                None => String::new(),
            };
            ui.label(format!(
                "camera {:.2} {:.2} {:.2}  yaw {:.1}  pitch {:.1}{feet}",
                c.position.x,
                c.position.y,
                c.position.z,
                c.yaw.to_degrees(),
                c.pitch.to_degrees()
            ));
        });
    crate::controls::ui(ctx);
}
