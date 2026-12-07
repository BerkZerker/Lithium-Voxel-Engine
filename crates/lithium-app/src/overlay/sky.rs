//! The overlay's "Sky and time" section: the day length (a `SetDayLength`
//! command the app issues; the hour and stopping the day are the pause
//! menu's World screen), a fixed sun for look development, the clouds, and
//! the moon, stars and night exposure of the pack's `sky.toml` for this
//! session.

use std::ops::RangeInclusive;

use egui::SliderClamping::Edits;
use lithium_core::World;
use lithium_render::RenderSettings;

use crate::sky::TimeRequest;

/// Range of the fixed sun's elevation slider in degrees: the whole sky,
/// night included (a -10..90 range clamped a night sun up to -10 degrees
/// every frame).
const ELEVATION_RANGE_DEG: RangeInclusive<f32> = -90.0..=90.0;

/// Draw the section; returns the time change asked for, if any.
pub(super) fn ui(
    ui: &mut egui::Ui,
    world: &World,
    settings: &mut RenderSettings,
) -> Option<TimeRequest> {
    let mut request = None;
    egui::CollapsingHeader::new("Sky and time")
        .default_open(true)
        .show(ui, |ui| {
            ui.label(crate::sky::overlay_line(world));
            let running = world.clock.day.is_running();
            let mut minutes = world.clock.day.day_length_s() as f32 / 60.0;
            if running
                && ui
                    .add(
                        egui::Slider::new(&mut minutes, 1.0..=120.0)
                            .logarithmic(true)
                            .clamping(Edits)
                            .text("day length (min)"),
                    )
                    .drag_stopped()
            {
                request = Some(TimeRequest::DayLength(
                    (minutes * 60.0).round().max(1.0) as u32
                ));
            }
            fixed_sun(ui, world, settings);
            clouds(ui, settings);
            night(ui, settings);
        });
    request
}

/// "Fix the sun": a sun direction that ignores the hour (presentation).
fn fixed_sun(ui: &mut egui::Ui, world: &World, settings: &mut RenderSettings) {
    let mut fixed = settings.sun_override.is_some();
    if ui
        .checkbox(&mut fixed, "fix the sun")
        .on_hover_text("draw the sun where the sliders put it; the world's hour runs on")
        .changed()
    {
        settings.sun_override = fixed.then(|| settings.sky.sun.sun_dir(world.clock.hour() as f32));
    }
    let Some(dir) = settings.sun_override else {
        return;
    };
    // The angles are read back from the direction every frame, so the
    // elevation range must cover every sun position.
    let (az, el) = RenderSettings::angles_of(dir);
    let (mut az_deg, mut el_deg) = (az.to_degrees(), el.to_degrees());
    let a = ui.add(
        egui::Slider::new(&mut az_deg, -180.0..=180.0)
            .clamping(Edits)
            .text("sun azimuth"),
    );
    let e = ui.add(
        egui::Slider::new(&mut el_deg, ELEVATION_RANGE_DEG)
            .clamping(Edits)
            .text("sun elevation"),
    );
    if a.changed() || e.changed() {
        settings.set_sun_angles(az_deg.to_radians(), el_deg.to_radians());
    }
}

/// The voxel cloud layer: on or off, coverage, density and height.
fn clouds(ui: &mut egui::Ui, settings: &mut RenderSettings) {
    ui.checkbox(&mut settings.clouds, "clouds");
    ui.add_enabled_ui(settings.clouds, |ui| {
        let c = &mut settings.sky.clouds;
        ui.add(
            egui::Slider::new(&mut c.coverage, 0.0..=1.0)
                .clamping(Edits)
                .text("cloud coverage"),
        );
        ui.add(
            egui::Slider::new(&mut c.density, 0.02..=4.0)
                .logarithmic(true)
                .clamping(Edits)
                .text("cloud density (1/m)"),
        );
        ui.add(
            egui::Slider::new(&mut c.altitude_m, 20.0..=600.0)
                .clamping(Edits)
                .text("cloud base (m)"),
        );
    });
}

/// Moon, stars and the night exposure floor.
fn night(ui: &mut egui::Ui, settings: &mut RenderSettings) {
    let sky = &mut settings.sky;
    ui.add(
        egui::Slider::new(&mut sky.moon.intensity, 0.0..=0.5)
            .logarithmic(true)
            .clamping(Edits)
            .text("moon intensity"),
    );
    ui.add(
        egui::Slider::new(&mut sky.stars.intensity, 0.0..=8.0)
            .clamping(Edits)
            .text("stars"),
    );
    ui.add(
        egui::Slider::new(&mut sky.exposure.floor_ev, -16.0..=0.0)
            .clamping(Edits)
            .text("exposure floor (EV)"),
    )
    .on_hover_text("the darkest scene auto exposure still brightens; darker is shown darker");
}

#[cfg(test)]
mod tests {
    use super::*;

    fn world() -> World {
        lithium_core::testutil::world(lithium_core::WorldConfig::from_levels(vec![
            lithium_core::LevelConfig {
                dims: glam::UVec3::splat(2),
                max_trace_distance: f32::INFINITY,
            },
        ]))
    }

    /// Run the section for a few frames without input.
    fn show(world: &World, settings: &mut RenderSettings) -> Option<TimeRequest> {
        let ctx = egui::Context::default();
        let mut r = None;
        for _ in 0..3 {
            let mut out = ctx.run_ui(egui::RawInput::default(), |u| {
                r = r.or(super::ui(u, world, settings));
            });
            out.textures_delta.clear();
        }
        r
    }

    #[test]
    fn a_fixed_night_sun_stays_below_the_horizon() {
        // A fixed sun anywhere in the sky survives the sliders.
        let w = world();
        let mut s = RenderSettings::default();
        for quarter in 0..96 {
            let d = s.sky.sun.sun_dir(quarter as f32 / 4.0);
            let el = RenderSettings::angles_of(d).1.to_degrees();
            assert!(ELEVATION_RANGE_DEG.contains(&el), "{el} at {quarter}");
        }
        s.sun_override = Some(s.sky.sun.sun_dir(0.0));
        let before = s.clone();
        assert_eq!(show(&w, &mut s), None, "no input, no command");
        let el = RenderSettings::angles_of(s.sun_override.unwrap()).1;
        assert!(el.to_degrees() < -30.0);
        assert_eq!(s, before);
        // Values beyond the slider ranges survive.
        s.sky.moon.intensity = 3.0;
        s.sky.exposure.floor_ev = -20.0;
        show(&w, &mut s);
        assert_eq!(
            (s.sky.moon.intensity, s.sky.exposure.floor_ev),
            (3.0, -20.0)
        );
    }
}
