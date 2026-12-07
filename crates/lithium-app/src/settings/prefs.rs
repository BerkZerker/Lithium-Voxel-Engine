//! The player's preferences: `prefs.toml` beside `settings.toml`, kept per
//! machine like the other machine settings. What the settings menu sets
//! that is not a quality knob of [`super::MachineSettings`]: the look
//! choices that are player settings (fog slices, torch flicker, brightness,
//! clouds), vsync, the field of view, the mouse, mute and music, and the
//! key bindings.
//!
//! Not in `settings.toml`: that file is set aside when the GPU changes, and
//! a new GPU should not lose the player's keys. Each look field is `None`
//! until the player sets it, so the pack's `look.toml` stays the default; a
//! command line flag for the same setting wins for its session.
//! `--no-settings`, `--offscreen` and `--bench` read and write no file, so
//! screenshots and benchmarks never see it.

use std::path::{Path, PathBuf};

use anyhow::{Context as _, Result};
use lithium_render::{Camera, RenderSettings};
use serde::{Deserialize, Serialize};

use crate::actions::Bindings;
use crate::cli::RenderArgs;
use crate::fly::FlyController;

/// Name of the file, in the settings file's directory.
pub(crate) const PREFS_FILE_NAME: &str = "prefs.toml";

/// Brightness the settings offer, in stops on top of the automatic
/// exposure (`RenderSettings::exposure_compensation`).
pub(crate) const BRIGHTNESS_EV: std::ops::RangeInclusive<f32> = -2.0..=2.0;
/// Fog emitter slices the settings offer (`[fog] emitter_slices`).
pub(crate) const FOG_SLICES: std::ops::RangeInclusive<u32> = 1..=4;
/// Field of view range in degrees.
pub(crate) const FOV_DEG: std::ops::RangeInclusive<f32> = 50.0..=120.0;
/// Mouse sensitivity range (a multiple of the default).
pub(crate) const SENSITIVITY: std::ops::RangeInclusive<f32> = 0.1..=5.0;
/// Step smoothing range in seconds (0 snaps).
pub(crate) const STEP_SMOOTHING_S: std::ops::RangeInclusive<f32> = 0.0..=0.3;

/// Video choices beyond the machine's quality knobs.
#[derive(Debug, Clone, Copy, Default, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub(crate) struct VideoPrefs {
    /// Froxel slices per fog emitter sample (1 to 4).
    pub fog_slices: Option<u32>,
    /// Torch and flame light wavers.
    pub torch_flicker: Option<bool>,
    /// Brightness: stops on top of the automatic exposure.
    pub brightness: Option<f32>,
    /// Clouds drawn.
    pub clouds: Option<bool>,
    /// Grass and trees sway in the wind (the sway pass's GPU time).
    pub foliage_animation: Option<bool>,
    /// Vsync.
    pub vsync: Option<bool>,
}

/// The camera and the mouse.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub(crate) struct CameraPrefs {
    /// Horizontal field of view in degrees (`None`: the pack's).
    pub fov_deg: Option<f32>,
    /// Mouse look speed as a multiple of the default.
    pub sensitivity: f32,
    /// Mouse up looks down.
    pub invert_y: bool,
    /// Seconds the walking eye takes to follow a step up or down
    /// (`PlayerView::eye_smoothing`); 0 snaps.
    pub step_smoothing_s: f32,
}

impl CameraPrefs {
    /// The step smoothing to use, within [`STEP_SMOOTHING_S`].
    pub(crate) fn step_smoothing(&self) -> f32 {
        self.step_smoothing_s
            .clamp(*STEP_SMOOTHING_S.start(), *STEP_SMOOTHING_S.end())
    }
}

impl Default for CameraPrefs {
    fn default() -> Self {
        Self {
            fov_deg: None,
            sensitivity: 1.0,
            invert_y: false,
            step_smoothing_s: crate::player::DEFAULT_EYE_SMOOTHING,
        }
    }
}

/// Sound switches (the volumes are machine settings' `audio`).
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub(crate) struct AudioPrefs {
    /// All sound muted (M).
    pub muted: bool,
    /// The background music plays (Shift+M).
    pub music: bool,
}

impl Default for AudioPrefs {
    fn default() -> Self {
        Self {
            muted: false,
            music: true,
        }
    }
}

/// The contents of `prefs.toml`.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub(crate) struct Prefs {
    /// Look choices.
    pub video: VideoPrefs,
    /// Camera and mouse.
    pub camera: CameraPrefs,
    /// Sound switches.
    pub audio: AudioPrefs,
    /// The key bindings (`None`: the defaults).
    pub controls: Option<Bindings>,
}

/// `prefs.toml` beside `settings` (the settings file path), if any.
pub(crate) fn path_beside(settings: Option<&Path>) -> Option<PathBuf> {
    settings.map(|p| p.with_file_name(PREFS_FILE_NAME))
}

impl Prefs {
    /// Read `path`; a missing file is the defaults, a broken one is
    /// logged and ignored (it is rewritten on the next save).
    pub(crate) fn load(path: &Path) -> Self {
        match std::fs::read_to_string(path) {
            Ok(text) => toml::from_str(&text).unwrap_or_else(|e| {
                log::warn!("prefs: ignoring {}: {e}", path.display());
                Self::default()
            }),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Self::default(),
            Err(e) => {
                log::warn!("prefs: reading {}: {e}", path.display());
                Self::default()
            }
        }
    }

    /// Write to `path` through a temporary file renamed into place.
    pub(crate) fn save(&self, path: &Path) -> Result<()> {
        if let Some(dir) = path.parent() {
            std::fs::create_dir_all(dir).with_context(|| format!("creating {}", dir.display()))?;
        }
        let text = format!(
            "# Lithium player preferences: look choices, camera, mouse, sound\n\
             # switches and key bindings (written by the settings menu).\n\n{}",
            toml::to_string_pretty(self).context("writing prefs TOML")?
        );
        let tmp = path.with_extension("toml.tmp");
        std::fs::write(&tmp, text).with_context(|| format!("writing {}", tmp.display()))?;
        std::fs::rename(&tmp, path).with_context(|| format!("replacing {}", path.display()))?;
        Ok(())
    }

    /// The bindings to play with: the saved table topped up with the
    /// defaults of actions it lacks, else the defaults.
    pub(crate) fn bindings(&self) -> Bindings {
        match &self.controls {
            Some(b) => {
                let mut b = b.clone();
                b.merge_defaults();
                b
            }
            None => Bindings::default(),
        }
    }

    /// At start: the look choices into `render`, the foliage animation
    /// into `sway` and the field of view into `camera`, except where
    /// `args` gave the flag; returns the vsync to start with.
    pub(crate) fn apply_at_start(
        &self,
        args: &RenderArgs,
        render: &mut RenderSettings,
        sway: &mut bool,
        camera: &mut Camera,
    ) -> bool {
        let v = &self.video;
        if let Some(n) = v.fog_slices {
            render.fog_settings.emitter_step = n.clamp(*FOG_SLICES.start(), *FOG_SLICES.end());
        }
        if args.lighting.torch_flicker.is_none()
            && let Some(on) = v.torch_flicker
        {
            render.torch_flicker = on;
        }
        if args.lighting.exposure_compensation.is_none()
            && let Some(ev) = v.brightness
        {
            render.exposure_compensation = ev.clamp(*BRIGHTNESS_EV.start(), *BRIGHTNESS_EV.end());
        }
        if args.sky.clouds.is_none()
            && let Some(on) = v.clouds
        {
            render.clouds = on;
        }
        if args.wind.sway.is_none()
            && let Some(on) = v.foliage_animation
        {
            *sway = on;
        }
        if args.fov.is_none() {
            self.apply_fov(camera);
        }
        args.vsync || v.vsync.unwrap_or(false)
    }

    /// The field of view into `camera`, if set.
    pub(crate) fn apply_fov(&self, camera: &mut Camera) {
        if let Some(f) = self.camera.fov_deg {
            camera.fov_x = f.clamp(*FOV_DEG.start(), *FOV_DEG.end()).to_radians();
        }
    }

    /// The mouse settings into `fly`.
    pub(crate) fn apply_mouse(&self, fly: &mut FlyController) {
        let s = self
            .camera
            .sensitivity
            .clamp(*SENSITIVITY.start(), *SENSITIVITY.end());
        fly.sensitivity = FlyController::DEFAULT_SENSITIVITY * s;
        fly.invert_y = self.camera.invert_y;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use clap::Parser;

    #[derive(Parser)]
    struct TestCli {
        #[command(flatten)]
        render: RenderArgs,
    }

    #[test]
    fn round_trips_with_bindings_and_ignores_broken_files() {
        let dir = std::env::temp_dir().join(format!("lithium-prefs-{}", std::process::id()));
        let path = path_beside(Some(&dir.join("settings.toml"))).expect("beside");
        assert_eq!(path, dir.join(PREFS_FILE_NAME));
        assert_eq!(Prefs::load(&path), Prefs::default());
        let mut bindings = Bindings::default();
        bindings.rebind(
            crate::actions::Action::Inventory,
            None,
            crate::actions::Input::Key(winit::keyboard::KeyCode::Tab),
            crate::actions::Mods::NONE,
        );
        let p = Prefs {
            video: VideoPrefs {
                fog_slices: Some(2),
                clouds: Some(false),
                ..Default::default()
            },
            camera: CameraPrefs {
                fov_deg: Some(90.0),
                sensitivity: 1.5,
                invert_y: true,
                step_smoothing_s: 0.0,
            },
            audio: AudioPrefs {
                muted: true,
                music: false,
            },
            controls: Some(bindings.clone()),
        };
        p.save(&path).expect("save");
        let back = Prefs::load(&path);
        assert_eq!(back, p);
        assert_eq!(back.bindings(), bindings);
        std::fs::write(&path, "[video]\nshade = 1\n").expect("write");
        assert_eq!(Prefs::load(&path), Prefs::default());
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn flags_win_over_prefs() {
        let p = Prefs {
            video: VideoPrefs {
                torch_flicker: Some(false),
                clouds: Some(false),
                foliage_animation: Some(false),
                vsync: Some(true),
                ..Default::default()
            },
            camera: CameraPrefs {
                fov_deg: Some(100.0),
                ..Default::default()
            },
            ..Default::default()
        };
        let (mut r, mut cam, mut sway) = (RenderSettings::default(), Camera::default(), true);
        let plain = TestCli::parse_from(["lithium"]).render;
        assert!(p.apply_at_start(&plain, &mut r, &mut sway, &mut cam));
        assert!(!r.torch_flicker && !r.clouds && !sway);
        assert!((cam.fov_x - 100f32.to_radians()).abs() < 1e-6);
        let flags = TestCli::parse_from([
            "lithium",
            "--clouds",
            "on",
            "--fov",
            "70",
            "--torch-flicker",
            "on",
            "--sway",
            "on",
        ])
        .render;
        let (mut r, mut cam, mut sway) = (RenderSettings::default(), Camera::default(), true);
        let fov = cam.fov_x;
        p.apply_at_start(&flags, &mut r, &mut sway, &mut cam);
        assert!(
            r.torch_flicker && r.clouds && sway,
            "the flags' values stay"
        );
        assert_eq!(cam.fov_x, fov, "--fov was given: Scene::build set it");
        let mut fly = FlyController::default();
        let mouse = Prefs {
            camera: CameraPrefs {
                sensitivity: 2.0,
                invert_y: true,
                ..Default::default()
            },
            ..Default::default()
        };
        mouse.apply_mouse(&mut fly);
        assert_eq!(fly.sensitivity, 2.0 * FlyController::DEFAULT_SENSITIVITY);
        assert!(fly.invert_y);
    }
}
