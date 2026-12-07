//! The overlay's "Lighting" section: the sun's size and intensity, tone map
//! and exposure, sky, GI and denoiser settings (the time of day and a fixed
//! sun are in "Sky and time", `overlay/sky.rs`). Everything edits
//! [`RenderSettings`], which reaches the shaders through the frame uniform
//! without rebuilding a pipeline.
//!
//! Every slider uses [`egui::SliderClamping::Edits`]: a value set on the
//! command line outside a slider's range stays as it is until the user
//! drags that slider (egui's default clamps and overwrites it on the first
//! visible frame). `FrameUniform::new` is the one place values
//! are clamped for the GPU.

use egui::SliderClamping::Edits;
use lithium_render::RenderSettings;
use lithium_render::settings::MAX_ATROUS_ITERATIONS;

/// Draw the collapsible lighting section into `ui`. Returns true when
/// "reset lighting history" was clicked (the app then calls
/// `Renderer::reset_history`, a one-shot).
pub(super) fn ui(ui: &mut egui::Ui, settings: &mut RenderSettings) -> bool {
    let mut reset = false;
    egui::CollapsingHeader::new("Lighting")
        .default_open(true)
        .show(ui, |ui| {
            sun(ui, settings);
            ui.separator();
            exposure(ui, settings);
            ui.add(
                egui::Slider::new(&mut settings.sky_intensity, 0.0..=4.0)
                    .clamping(Edits)
                    .text("sky intensity"),
            );
            atmosphere(ui, settings);
            ui.add(
                egui::Slider::new(&mut settings.color_variation, 0.0..=3.0)
                    .clamping(Edits)
                    .text("voxel colour variation"),
            );
            ui.separator();
            ui.checkbox(&mut settings.gi, "one-bounce GI");
            ui.add_enabled_ui(settings.gi, |ui| {
                ui.add(
                    egui::Slider::new(&mut settings.gi_rays, 1..=16)
                        .clamping(Edits)
                        .text("GI rays / pixel"),
                );
                ui.horizontal(|ui| {
                    ui.label("pixels per bounce ray");
                    for n in [1, 2, 4] {
                        ui.selectable_value(&mut settings.gi_interleave, n, n.to_string());
                    }
                });
                ui.add(
                    egui::Slider::new(&mut settings.gi_distance, 4.0..=512.0)
                        .logarithmic(true)
                        .clamping(Edits)
                        .text("GI ray length (m)"),
                );
                ui.checkbox(&mut settings.light_pages, "light pages")
                    .on_hover_text("the static light baked per voxel face (emitters, their bounces, the sky each face sees); off traces it live");
            });
            ui.checkbox(&mut settings.denoise, "denoise (temporal + à-trous)");
            ui.add_enabled_ui(settings.denoise, |ui| {
                ui.add(
                    egui::Slider::new(&mut settings.temporal_alpha_min, 0.01..=1.0)
                        .logarithmic(true)
                        .clamping(Edits)
                        .text("temporal alpha floor"),
                );
                ui.add(
                    egui::Slider::new(&mut settings.atrous_iterations, 0..=MAX_ATROUS_ITERATIONS)
                        .clamping(Edits)
                        .text("à-trous iterations"),
                );
                ui.checkbox(&mut settings.foliage_filter, "foliage edge stopping")
                    .on_hover_text("blend grass blades at the same distance: smoother in motion, flatter at rest");
            });
            reset = ui.button("reset lighting history").clicked();
        });
    reset
}

/// Tone map, auto or manual exposure, compensation and adaptation.
fn exposure(ui: &mut egui::Ui, settings: &mut RenderSettings) {
    ui.checkbox(&mut settings.auto_exposure, "auto exposure");
    ui.add_enabled_ui(settings.auto_exposure, |ui| {
        ui.add(
            egui::Slider::new(&mut settings.exposure_speed, 0.1..=10.0)
                .logarithmic(true)
                .clamping(Edits)
                .text("adaptation rate (1/s)"),
        );
        ui.add(
            egui::Slider::new(&mut settings.auto_exposure_strength, 0.0..=1.0)
                .clamping(Edits)
                .text("adaptation strength"),
        );
    });
    ui.add_enabled_ui(!settings.auto_exposure, |ui| {
        ui.add(
            egui::Slider::new(&mut settings.exposure, 0.1..=8.0)
                .logarithmic(true)
                .clamping(Edits)
                .text("manual exposure"),
        );
    });
    ui.add(
        egui::Slider::new(&mut settings.exposure_compensation, -4.0..=4.0)
            .clamping(Edits)
            .text("exposure compensation (EV)"),
    );
}

/// Haze and aerial perspective (the rest of the atmosphere is code-only).
fn atmosphere(ui: &mut egui::Ui, settings: &mut RenderSettings) {
    let mut haze = settings.atmosphere.haze();
    if ui
        .add(
            egui::Slider::new(&mut haze, 0.0..=20.0)
                .logarithmic(true)
                .clamping(Edits)
                .text("haze (x Earth aerosols)"),
        )
        .changed()
    {
        settings.atmosphere.set_haze(haze);
    }
    ui.add(
        egui::Slider::new(&mut settings.atmosphere.aerial_distance_scale, 0.0..=64.0)
            .clamping(Edits)
            .text("aerial perspective (distance x)"),
    );
}

/// Sun disc size and intensity.
fn sun(ui: &mut egui::Ui, settings: &mut RenderSettings) {
    ui.add(
        egui::Slider::new(&mut settings.sun_radius_deg, 0.0..=10.0)
            .clamping(Edits)
            .text("sun radius (deg)"),
    );
    ui.add(
        egui::Slider::new(&mut settings.sun_intensity, 0.0..=10.0)
            .clamping(Edits)
            .text("sun intensity"),
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Run the section for a few frames without input.
    fn show(settings: &mut RenderSettings) {
        let ctx = egui::Context::default();
        for _ in 0..3 {
            let mut out = ctx.run_ui(egui::RawInput::default(), |u| {
                super::ui(u, settings);
            });
            // No renderer here: drop the font atlas upload deliberately.
            out.textures_delta.clear();
        }
    }

    #[test]
    fn showing_the_section_keeps_values_outside_slider_ranges() {
        // CLI values beyond the slider ranges survive the overlay.
        let mut s = RenderSettings {
            gi_rays: 16,
            exposure: 12.0,
            sun_radius_deg: 9.0,
            gi_distance: 2.0,
            color_variation: 5.0,
            sun_intensity: 20.0,
            ..RenderSettings::default()
        };
        let before = s.clone();
        show(&mut s);
        assert_eq!(s.gi_rays, 16);
        assert_eq!(s.exposure, 12.0);
        assert_eq!(s.sun_radius_deg, 9.0);
        assert_eq!(s.gi_distance, 2.0);
        assert_eq!(s.color_variation, 5.0);
        assert_eq!(s.sun_intensity, 20.0);
        assert_eq!(s, before);
    }
}
