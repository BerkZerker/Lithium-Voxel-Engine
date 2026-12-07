//! The overlay's per-level trace distance overrides
//! (`RenderSettings::max_trace_distance`): where each level hands over to
//! the next coarser one, before the LOD bias.

use lithium_core::World;
use lithium_core::consts::MAX_LEVELS;
use lithium_render::RenderSettings;

/// Longest override the slider offers, in metres.
const MAX_OVERRIDE_M: f32 = 4096.0;

/// Draw the collapsible "level distances" section into `ui`.
pub(super) fn ui(ui: &mut egui::Ui, world: &World, settings: &mut RenderSettings) {
    egui::CollapsingHeader::new("level distances")
        .default_open(false)
        .show(ui, |ui| {
            for (i, level) in world.levels.iter().enumerate().take(MAX_LEVELS) {
                let configured = level.max_trace_distance;
                ui.horizontal(|ui| {
                    let mut on = settings.max_trace_distance[i].is_some();
                    if ui.checkbox(&mut on, format!("L{i}")).changed() {
                        let start = if configured.is_finite() {
                            configured
                        } else {
                            MAX_OVERRIDE_M
                        };
                        settings.max_trace_distance[i] = on.then_some(start);
                    }
                    match settings.max_trace_distance[i].as_mut() {
                        Some(d) => {
                            ui.add(
                                egui::Slider::new(d, 1.0..=MAX_OVERRIDE_M)
                                    .logarithmic(true)
                                    .clamping(egui::SliderClamping::Edits)
                                    .suffix(" m"),
                            );
                        }
                        None if configured.is_finite() => {
                            ui.label(format!("{configured:.0} m (world)"));
                        }
                        None => {
                            ui.label("unlimited (world)");
                        }
                    }
                });
            }
        });
}
