//! The settings screen's Video, Audio and Camera tabs. Changes apply at
//! once and mark the menu dirty; the app saves the machine settings and
//! `prefs.toml` when the settings screen closes (`app/menu.rs`).

use egui::Ui;
use glam::UVec3;
use lithium_core::LevelConfig;
use lithium_core::consts::MAX_LEVELS;
use lithium_render::settings::{LightingRes, RESOLUTION_SCALES, resolution_scale};

use super::layout;
use super::theme::Theme;
use super::{Menu, SettingsInputs};
use crate::settings::prefs::{BRIGHTNESS_EV, FOG_SLICES, FOV_DEG, SENSITIVITY, STEP_SMOOTHING_S};
use crate::settings::{UpscalerChoice, ViewSettings};

/// Range of the detail distance slider (`RenderSettings::lod_bias`).
const DETAIL_DISTANCE: std::ops::RangeInclusive<f32> = 0.25..=4.0;

/// Volume slider range in dB.
const VOLUME_DB: std::ops::RangeInclusive<f32> = -60.0..=12.0;

/// The Video tab: quality preset, view and detail distance, resolution,
/// lighting, the look choices, vsync and the field of view.
pub(super) fn video(ui: &mut Ui, menu: &mut Menu, s: &mut SettingsInputs<'_>) {
    let t = menu.theme.clone();
    let mut changed = false;
    let ids: Vec<_> = s
        .machine
        .table
        .presets()
        .iter()
        .map(|p| p.id.clone())
        .collect();
    let names: Vec<&str> = ids.iter().map(|id| id.as_str()).collect();
    let current = ids.iter().position(|id| *id == s.machine.base.preset);
    let picked = layout::row(ui, &t, "quality preset", |ui| {
        layout::choice(ui, &t, &names, current)
    });
    if let Some(i) = picked
        && Some(i) != current
    {
        s.machine.select_preset(&ids[i], s.render);
        changed = true;
    }
    changed |= view_distance(ui, &t, s);
    changed |= sim_distance(ui, &t, s);
    if s.machine.apply_pending() && layout::wide(ui, &t, "Apply", true) {
        menu.apply = true;
    }
    if let Some(w) = s.memory_warning {
        ui.colored_label(menu.theme.warning, w.to_string());
    }
    let r = &mut *s.render;
    let text = format!("{:.0} %", r.lod_bias * 100.0);
    let slider = egui::Slider::new(&mut r.lod_bias, DETAIL_DISTANCE)
        .logarithmic(true)
        .clamping(egui::SliderClamping::Always);
    changed |= layout::slider(ui, &t, "detail distance", slider, text)
        .on_hover_text(
            "Where each level of detail hands over to the next: higher keeps the fine voxels further out and costs more",
        )
        .changed();
    changed |= upscaler(ui, &t, s);
    let r = &mut *s.render;
    let mut step = RESOLUTION_SCALES
        .iter()
        .position(|&x| x == resolution_scale(r.resolution_scale))
        .unwrap_or(RESOLUTION_SCALES.len() - 1);
    let text = format!("{:.0} %", RESOLUTION_SCALES[step] * 100.0);
    let slider = egui::Slider::new(&mut step, 0..=RESOLUTION_SCALES.len() - 1);
    if layout::slider(ui, &t, "resolution", slider, text).changed() {
        r.resolution_scale = RESOLUTION_SCALES[step];
        changed = true;
    }
    let mut lit = LightingRes::ALL
        .iter()
        .position(|&x| x == LightingRes::of(r))
        .unwrap_or(0);
    let text = format!("{} of pixels", LightingRes::ALL[lit].name());
    let slider = egui::Slider::new(&mut lit, 0..=LightingRes::ALL.len() - 1);
    if layout::slider(ui, &t, "lighting quality", slider, text)
        .on_hover_text(
            "The share of pixels the lighting traces; the others are filled from their neighbours",
        )
        .changed()
    {
        LightingRes::ALL[lit].apply(r);
        changed = true;
    }
    let partial = LightingRes::of(r) != LightingRes::Full;
    changed |= layout::check_if(
        ui,
        &t,
        partial,
        "full-resolution sun",
        &mut r.full_res_direct,
    )
    .on_hover_text("With partial lighting, trace the sun for every pixel anyway: crisper shadows")
    .changed();
    let text = format!("{:.2}", r.taau_sharpen);
    let slider = egui::Slider::new(&mut r.taau_sharpen, 0.0..=1.0);
    changed |= layout::slider(ui, &t, "sharpness", slider, text)
        .on_hover_text("Strength of the final sharpen (0.25 by default)")
        .changed();
    changed |= layout::check(ui, &t, "god rays", &mut r.god_rays).changed();
    let p = &mut s.prefs.video;
    let text = format!("{:+.2} EV", r.exposure_compensation);
    let slider = egui::Slider::new(&mut r.exposure_compensation, BRIGHTNESS_EV);
    if layout::slider(ui, &t, "brightness", slider, text)
        .on_hover_text("Stops on top of the automatic exposure: +1 doubles the brightness")
        .changed()
    {
        p.brightness = Some(r.exposure_compensation);
        changed = true;
    }
    let mut slices = r.fog_settings.emitter_step;
    let text = slices.to_string();
    let slider = egui::Slider::new(&mut slices, FOG_SLICES);
    if layout::slider(ui, &t, "fog slices", slider, text)
        .on_hover_text("Fog depth slices per light sample: 2 halves the cost of torch-lit fog, softer in depth")
        .changed()
    {
        r.fog_settings.emitter_step = slices;
        p.fog_slices = Some(slices);
        changed = true;
    }
    if layout::check(ui, &t, "torch flicker", &mut r.torch_flicker)
        .on_hover_text("The waver of torch and flame light")
        .changed()
    {
        p.torch_flicker = Some(r.torch_flicker);
        changed = true;
    }
    if layout::check(ui, &t, "clouds", &mut r.clouds).changed() {
        p.clouds = Some(r.clouds);
        changed = true;
    }
    if layout::check(ui, &t, "foliage animation", s.sway)
        .on_hover_text("Grass and trees sway in the wind (about 0.6 ms of GPU time a frame in a meadow at 1080p)")
        .changed()
    {
        p.foliage_animation = Some(*s.sway);
        changed = true;
    }
    if layout::check(ui, &t, "vsync", s.vsync).changed() {
        p.vsync = Some(*s.vsync);
        changed = true;
    }
    changed |= fov(ui, &t, s);
    menu.dirty |= changed;
}

/// The upscaler selector: every built-in upscaler and off, with those
/// unavailable on this build or GPU greyed out and explained beneath; a
/// pick applies immediately and saves with the machine settings. Returns
/// whether one was picked.
fn upscaler(ui: &mut Ui, t: &Theme, s: &mut SettingsInputs<'_>) -> bool {
    let all = UpscalerChoice::ALL;
    let names = all.map(UpscalerChoice::label);
    let refused = all.map(UpscalerChoice::unavailable);
    let current = UpscalerChoice::of(s.render).and_then(|c| all.iter().position(|&a| a == c));
    let picked = layout::row(ui, t, "upscaler", |ui| {
        layout::choice_if(ui, t, &names, current, &refused)
    });
    // One line a reason: "DLSS, DLSS Ray Reconstruction: not built with ...".
    let mut notes: Vec<(String, &str)> = Vec::new();
    for (c, why) in all.iter().zip(&refused) {
        let Some(why) = why.as_deref() else {
            continue;
        };
        match notes.iter_mut().find(|n| n.1 == why) {
            Some((names, _)) => *names = format!("{names}, {}", c.label()),
            None => notes.push((c.label().to_owned(), why)),
        }
    }
    for (names, why) in notes {
        layout::note(ui, format!("{names}: {why}"), t.text_weak);
    }
    match picked {
        Some(i) if Some(i) != current => {
            s.machine.set_upscaler(all[i], s.render);
            true
        }
        _ => false,
    }
}

/// Most margin chunks the simulation distance slider offers (64 m past
/// the drawn window).
const MAX_SLIDER_MARGIN: u32 = 16;

/// The simulation distance: how far past the camera water, fire and the
/// other rules run, in whole level 0 chunks past the drawn window's own
/// reach; applied live (Apply). Whether it moved.
fn sim_distance(ui: &mut Ui, t: &Theme, s: &mut SettingsInputs<'_>) -> bool {
    let view = &s.machine.base.view;
    let dims = UVec3::splat(view.window);
    let reach_m = |m: u32| lithium_core::config::sim_reach_chunks(dims, m) as f32 * 4.0;
    let mut m = lithium_core::config::sim_margin_for(dims, view.sim_distance_m as f32)
        .min(MAX_SLIDER_MARGIN);
    let text = format!("{:.0} m", reach_m(m));
    let slider = egui::Slider::new(&mut m, 0..=MAX_SLIDER_MARGIN);
    let moved = layout::slider(ui, t, "simulation distance", slider, text)
        .on_hover_text(
            "How far around you water flows and fire and grass spread; past it the world waits. Each 4 m keeps about 12 MB more of the world in memory (and as much on the GPU)",
        )
        .changed();
    if moved {
        s.machine.base.view.sim_distance_m = reach_m(m) as u32;
    }
    moved
}

/// The view distance: how many clipmap levels the machine settings keep
/// (each doubles the distance), saved with the preset's other values and
/// applied live (Apply); whether it moved.
fn view_distance(ui: &mut Ui, t: &Theme, s: &mut SettingsInputs<'_>) -> bool {
    let view = &s.machine.base.view;
    let window = view.window;
    let mut n = view.levels.len().clamp(1, MAX_LEVELS);
    // The coarsest level traces to its window's faces: the view ends past
    // its inscribed sphere, which is what the slider names.
    let reach = |n: usize| LevelConfig::inscribed_distance(UVec3::splat(window), (n - 1) as u8);
    let text = format!("{:.0} m", reach(n));
    let slider = egui::Slider::new(&mut n, 1..=MAX_LEVELS);
    let moved = layout::slider(ui, t, "view distance", slider, text)
        .on_hover_text("How far the world is drawn; each step doubles it and needs more memory")
        .changed();
    if moved {
        s.machine.base.view = ViewSettings {
            lod_bias: s.machine.base.view.lod_bias,
            sim_distance_m: s.machine.base.view.sim_distance_m,
            ..ViewSettings::with_levels(n, window)
        };
    }
    moved
}

/// The field of view slider (Video and Camera); whether it moved.
fn fov(ui: &mut Ui, t: &Theme, s: &mut SettingsInputs<'_>) -> bool {
    let mut deg = s.prefs.camera.fov_deg.unwrap_or(s.fov_deg);
    let text = format!("{deg:.0}°");
    let slider = egui::Slider::new(&mut deg, FOV_DEG);
    let moved = layout::slider(ui, t, "field of view", slider, text).changed();
    if moved {
        s.prefs.camera.fov_deg = Some(deg);
    }
    moved
}

/// The Audio tab: the four volumes, mute, music.
pub(super) fn audio(ui: &mut Ui, menu: &mut Menu, s: &mut SettingsInputs<'_>) {
    let t = menu.theme.clone();
    let mut changed = false;
    if s.audio.engine.is_none() {
        layout::note(
            ui,
            "sound is off this session (--no-audio or no device)",
            t.warning,
        );
    }
    let mut a = s.machine.base.audio;
    for (value, label) in [
        (&mut a.master_db, "master"),
        (&mut a.ambience_db, "ambience"),
        (&mut a.events_db, "effects"),
        (&mut a.music_db, "music"),
    ] {
        let text = format!("{:.0} dB", *value);
        let slider = egui::Slider::new(value, VOLUME_DB);
        changed |= layout::slider(ui, &t, label, slider, text).changed();
    }
    if changed {
        s.machine.base.audio = a;
        let e = &mut s.machine.effective.audio;
        (e.master_db, e.ambience_db, e.events_db, e.music_db) =
            (a.master_db, a.ambience_db, a.events_db, a.music_db);
        let live = *e;
        s.audio.set_settings(live);
    }
    let mut muted = s.audio.muted;
    if layout::check(ui, &t, "mute all sound (M)", &mut muted).changed() {
        s.audio.toggle_mute();
        s.prefs.audio.muted = s.audio.muted;
        changed = true;
    }
    let mut music = s.audio.music_on();
    let has_music = s.audio.has_music();
    if layout::check_if(ui, &t, has_music, "music (Shift+M)", &mut music).changed() {
        s.audio.toggle_music();
        s.prefs.audio.music = s.audio.music_on();
        changed = true;
    }
    menu.dirty |= changed;
}

/// The Camera tab: field of view, mouse sensitivity, invert, step
/// smoothing.
pub(super) fn camera(ui: &mut Ui, menu: &mut Menu, s: &mut SettingsInputs<'_>) {
    let t = menu.theme.clone();
    let mut changed = fov(ui, &t, s);
    let c = &mut s.prefs.camera;
    let text = format!("{:.2}×", c.sensitivity);
    let slider = egui::Slider::new(&mut c.sensitivity, SENSITIVITY).logarithmic(true);
    changed |= layout::slider(ui, &t, "mouse sensitivity", slider, text).changed();
    changed |= layout::check(ui, &t, "invert mouse Y", &mut c.invert_y).changed();
    let text = format!("{:.2} s", c.step_smoothing_s);
    let slider = egui::Slider::new(&mut c.step_smoothing_s, STEP_SMOOTHING_S);
    changed |= layout::slider(ui, &t, "step smoothing", slider, text)
        .on_hover_text("How long the walking camera takes to follow a step up or down; 0 snaps")
        .changed();
    menu.dirty |= changed;
}
