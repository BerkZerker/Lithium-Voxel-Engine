//! The sky and the time of day in the app (`docs/systems/lighting.md` "Sun
//! and sky"): the world's start hour and day length from the content pack's
//! `sky.toml` and the command line, and the keys and overlay controls that
//! change the hour, all through the world's `SetTime` and `SetDayLength`
//! commands. The renderer and the sound engine read `World::clock` every
//! frame.

use clap::Args;
use lithium_core::sky::SkySettings;
use lithium_core::{CommandKind, CommandOutcome, DayPhase, World};
use lithium_render::RenderSettings;

use crate::cli::parse_finite;

/// Sky and time flags (flattened into `RenderArgs`).
#[derive(Debug, Clone, Args)]
pub struct SkyArgs {
    /// Hour the world's clock starts at (wraps at 24; a world setting
    /// saves and recordings keep; then the hour runs with the clock).
    /// Default: the content pack's sky.toml (09:00).
    #[arg(long, allow_hyphen_values = true, value_parser = parse_finite)]
    pub time_of_day: Option<f32>,
    /// Seconds of simulated time per day (0 stops the time of day).
    /// Default: the content pack's (1440, 24 minutes).
    #[arg(long)]
    pub day_length: Option<u32>,
    /// The darkest scene auto exposure still adapts to, in EV below the
    /// daylight reference (-24 to 0); darker scenes (night, caves) are
    /// shown darker. Default: the content pack's (-6).
    #[arg(long, allow_hyphen_values = true, value_parser = parse_floor)]
    pub exposure_floor: Option<f32>,
    /// The voxel cloud layer: on (default) or off (frames as without
    /// clouds).
    #[arg(long, value_parser = crate::wind::parse_on_off)]
    pub clouds: Option<bool>,
    /// Coverage of the cloud field, 0 (clear) to 1 (overcast). Default:
    /// the content pack's (0.45).
    #[arg(long, value_parser = parse_unit)]
    pub cloud_coverage: Option<f32>,
    /// Extinction per metre inside a cloud cell, 0 to 16: low values
    /// make thin parts and edges translucent, high ones opaque blocks.
    /// Default: the content pack's.
    #[arg(long, value_parser = parse_cloud_density)]
    pub cloud_density: Option<f32>,
}

fn parse_cloud_density(s: &str) -> Result<f32, String> {
    let v = parse_finite(s)?;
    if (0.0..=16.0).contains(&v) {
        Ok(v)
    } else {
        Err(format!("{v} is outside 0..=16"))
    }
}

fn parse_unit(s: &str) -> Result<f32, String> {
    let v = parse_finite(s)?;
    if (0.0..=1.0).contains(&v) {
        Ok(v)
    } else {
        Err(format!("{v} is outside 0..=1"))
    }
}

fn parse_floor(s: &str) -> Result<f32, String> {
    let v = parse_finite(s)?;
    if (-24.0..=0.0).contains(&v) {
        Ok(v)
    } else {
        Err(format!("{v} is outside -24..=0 EV"))
    }
}

impl SkyArgs {
    /// The pack's sky with the flags applied.
    pub(crate) fn settings(&self, pack: &SkySettings) -> SkySettings {
        let mut s = *pack;
        if let Some(h) = self.time_of_day {
            s.time.start_hour = (h as f64).rem_euclid(24.0);
        }
        if let Some(d) = self.day_length {
            s.time.day_length_s = d;
        }
        if let Some(f) = self.exposure_floor {
            s.exposure.floor_ev = f;
        }
        if let Some(c) = self.cloud_coverage {
            s.clouds.coverage = c;
        }
        if let Some(d) = self.cloud_density {
            s.clouds.density = d;
        }
        s
    }
}

/// Start `world`'s day and give `settings` the sky (a new world; a load
/// or a replay then installs its own day).
pub(crate) fn install(world: &mut World, settings: &mut RenderSettings, sky: &SkySettings) {
    world.clock.day = sky.time.cycle(world.clock.step);
    settings.sky = *sky;
}

impl SkyArgs {
    /// The flags that are render settings (`--clouds`).
    pub(crate) fn apply_render(&self, settings: &mut RenderSettings) {
        if let Some(on) = self.clouds {
            settings.clouds = on;
        }
    }
}

/// A change of the time of day the overlay asks for (issued by the app
/// as a command).
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) enum TimeRequest {
    /// `SetTime` to this hour.
    Hour(f64),
    /// `SetDayLength` to these seconds (0 stops the day).
    DayLength(u32),
    /// Stop the day, or restart it ([`toggle_pause`]).
    TogglePause,
    /// Move the time of day by these hours ([`scrub`]).
    Scrub(f64),
}

/// How the app restarts a stopped day.
#[derive(Debug, Clone, Copy)]
pub(crate) struct DayControl {
    /// The day length "time runs" restarts the day with.
    pub resume_s: u32,
}

impl DayControl {
    /// The control for a world whose days last `day_length_s` (the
    /// pack's when the world starts stopped).
    pub(crate) fn new(day_length_s: u32, pack: &SkySettings) -> Self {
        let resume_s = if day_length_s > 0 {
            day_length_s
        } else {
            pack.time.day_length_s.max(1)
        };
        Self { resume_s }
    }
}

/// Hours the overlay's "-1 h" and "+1 h" move the time of day.
pub(crate) const SCRUB_HOURS: f64 = 1.0;

/// Issue `r` as a command; returns the status line.
pub(crate) fn apply(world: &mut World, control: &mut DayControl, r: TimeRequest) -> String {
    let kind = match r {
        TimeRequest::TogglePause => return toggle_pause(world, control),
        TimeRequest::Scrub(h) => return scrub(world, control, h),
        TimeRequest::Hour(h) => CommandKind::SetTime {
            hour: DayPhase::from_hours(h),
        },
        TimeRequest::DayLength(s) => {
            let now = world.clock.day.day_length_s();
            if s == 0 && now > 0 {
                control.resume_s = now;
            }
            CommandKind::SetDayLength { seconds: s }
        }
    };
    match world.issue(kind) {
        Ok(CommandOutcome::Time(d)) => status(world, &d),
        Ok(_) => String::new(),
        Err(e) => format!("time: {e}"),
    }
}

/// Stop the time of day, or restart it at the length it had.
fn toggle_pause(world: &mut World, control: &mut DayControl) -> String {
    let len = if world.clock.day.is_running() {
        0
    } else {
        control.resume_s
    };
    apply(world, control, TimeRequest::DayLength(len))
}

/// Move the time of day by `hours`.
fn scrub(world: &mut World, control: &mut DayControl, hours: f64) -> String {
    let h = (world.clock.hour() + hours).rem_euclid(24.0);
    apply(world, control, TimeRequest::Hour(h))
}

/// "time 18:30, 24 min days" or "time 18:30, stopped".
fn status(world: &World, d: &lithium_core::DayCycle) -> String {
    let minutes = (world.clock.hour() * 60.0).round() as u32 % (24 * 60);
    let len = d.day_length_s();
    let clock = format!("{:02}:{:02}", minutes / 60, minutes % 60);
    if len == 0 {
        format!("time {clock}, stopped")
    } else {
        format!("time {clock}, {:.1} min days", len as f64 / 60.0)
    }
}

/// The overlay's time line.
pub(crate) fn overlay_line(world: &World) -> String {
    status(world, &world.clock.day)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn time_requests_issue_commands() {
        let mut w = lithium_core::testutil::world(lithium_core::WorldConfig::from_levels(vec![
            lithium_core::LevelConfig {
                dims: glam::UVec3::splat(2),
                max_trace_distance: f32::INFINITY,
            },
        ]));
        let sky = SkySettings::default();
        let mut rs = RenderSettings::default();
        install(&mut w, &mut rs, &sky);
        assert!((w.clock.hour() - 9.0).abs() < 1e-9);
        w.log.start();
        let mut c = DayControl::new(w.clock.day.day_length_s(), &sky);
        let stopped = apply(&mut w, &mut c, TimeRequest::TogglePause);
        assert!(stopped.contains("stopped"), "{stopped}");
        assert!(!w.clock.day.is_running());
        apply(&mut w, &mut c, TimeRequest::Scrub(-SCRUB_HOURS));
        assert!((w.clock.hour() - 8.0).abs() < 1e-6);
        apply(&mut w, &mut c, TimeRequest::TogglePause);
        assert_eq!(w.clock.day.day_length_s(), 1440);
        assert_eq!(w.log.len(), 3, "every change is a logged command");
        let flags = SkyArgs {
            time_of_day: Some(-1.0),
            day_length: Some(0),
            exposure_floor: Some(-8.0),
            clouds: Some(false),
            cloud_coverage: Some(0.9),
            cloud_density: Some(0.5),
        };
        let s = flags.settings(&sky);
        assert_eq!((s.time.start_hour, s.time.day_length_s), (23.0, 0));
        assert_eq!((s.exposure.floor_ev, s.clouds.coverage), (-8.0, 0.9));
        assert_eq!(s.clouds.density, 0.5);
        flags.apply_render(&mut rs);
        assert!(!rs.clouds);
        assert!(parse_floor("1").is_err() && parse_floor("nan").is_err());
    }
}
