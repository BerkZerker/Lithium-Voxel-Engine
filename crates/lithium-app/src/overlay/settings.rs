//! The overlay's machine settings panel: the preset's numbers, what was
//! detected, calibration progress, "save" and "reset to detected". The
//! preset and the quality knobs a player sets are the settings menu's Video
//! tab (`crate::menu`); this is the dev view.

use lithium_render::RenderSettings;

use crate::settings::presets::describe_levels;
use crate::settings::{CALIBRATION_FRAMES, LiveSettings};

/// Draw the collapsible "machine settings" section into `ui`.
pub(super) fn ui(ui: &mut egui::Ui, machine: &mut LiveSettings, render: &mut RenderSettings) {
    egui::CollapsingHeader::new("machine settings")
        .default_open(false)
        .show(ui, |ui| {
            if let Some(p) = machine.table.get(&machine.base.preset) {
                ui.label(format!(
                    "{} (budget {:.1} ms)",
                    p.description, p.frame_budget_ms
                ));
            }
            let b = &machine.base;
            ui.label(format!(
                "{}, resolution {:.2}, lighting {:.2}, GI 1/{} px",
                describe_levels(&b.view.levels),
                b.render.resolution_scale,
                b.render.lighting_scale,
                b.render.gi_interleave,
            ));
            ui.label(format!(
                "detected: {} on {}; from {:?}{}",
                machine
                    .detected
                    .as_ref()
                    .map_or("-".into(), |d| d.to_string()),
                machine
                    .adapter
                    .as_ref()
                    .map_or("unknown GPU".into(), |a| a.summary()),
                machine.origin,
                if machine.overrides.any() {
                    ", flags override some values"
                } else {
                    ""
                }
            ));
            if let Some(cal) = &machine.calibrator {
                ui.label(format!(
                    "calibrating: {} / {CALIBRATION_FRAMES} frames against {:.1} ms",
                    cal.progress(),
                    cal.budget_ms()
                ));
            }
            ui.horizontal(|ui| {
                let can_save = machine.path.is_some();
                if ui
                    .add_enabled(can_save, egui::Button::new("save"))
                    .on_hover_text(
                        "Write the preset and the current quality knobs to the settings file",
                    )
                    .clicked()
                {
                    machine.save_from(render);
                }
                if ui
                    .add_enabled(
                        can_save && machine.detected.is_some(),
                        egui::Button::new("reset to detected"),
                    )
                    .clicked()
                {
                    machine.reset_to_detected(render);
                }
            });
            ui.label(match &machine.path {
                Some(p) => format!("file: {}", p.display()),
                None => "no settings file this session".into(),
            });
            if !machine.status.is_empty() {
                ui.label(&machine.status);
            }
        });
}
