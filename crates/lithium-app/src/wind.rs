//! Wind in the app (`docs/systems/wind.md`): the world's wind settings from
//! the command line (a session setting: direction, speed, gusts), and the
//! presentation of the field: [`WindView`] (albedo shading through the
//! renderer's `WindUniform`, a machine-local view setting) and the
//! presentation time.

use clap::Args;
use lithium_core::sway::{SwayParams, SwaySettings};
use lithium_core::{WindSettings, World};
use lithium_render::WindUniform;
use lithium_sim::wind::Emitters;

use crate::cli::parse_finite;

/// Wind flags (flattened into `RenderArgs`). A new world's wind is the
/// content pack's (`wind.toml`) blowing along the generator's grass comb
/// at the origin (`GeneratorPipeline::default_wind`), with these on top.
#[derive(Debug, Clone, Args)]
pub struct WindArgs {
    /// Prevailing wind direction in degrees from +x towards +z (a world
    /// setting saves keep; fire spreads downwind of its 16-sector
    /// rounding). Default: along the generated grass comb.
    #[arg(long, allow_hyphen_values = true, value_parser = parse_finite)]
    pub wind_dir: Option<f32>,
    /// Prevailing wind speed in m/s (a world setting; default 3).
    #[arg(long, value_parser = parse_speed)]
    pub wind_speed: Option<f32>,
    /// Gust amplitude in m/s (a world setting; default 3).
    #[arg(long, value_parser = parse_speed)]
    pub wind_gust: Option<f32>,
    /// Draw the wind: on (gust waves on foliage, swaying grass) or off
    /// (the frame is byte-identical to one without wind; the world's wind
    /// still drives fire). The F1 overlay's "draw the wind" toggles it.
    #[arg(long, default_value = "on", value_parser = parse_on_off, action = clap::ArgAction::Set)]
    pub wind: bool,
    /// Draw foliage swaying in the wind (grass, flowers and trees moved by
    /// the GPU's sway pass): on (default), or off (the gust shading stays;
    /// the frame equals one without sway, and the pass stops). Needs the
    /// wind drawn. The settings menu's "foliage animation" sets it for the
    /// machine; the flag wins for its session.
    #[arg(long, value_parser = parse_on_off)]
    pub sway: Option<bool>,
    /// Presentation time in seconds at which offscreen frames show the
    /// wind (added to the world clock): fixed, so frames converge,
    /// unless --wind-animate.
    #[arg(long, default_value_t = 0.0, value_parser = parse_time)]
    pub wind_time: f32,
    /// Offscreen: advance the wind by 1/60 s per frame (as --fly does).
    #[arg(long)]
    pub wind_animate: bool,
    /// Strength of the foliage albedo gust waves (1 = the designed
    /// amount, 0 = none).
    #[arg(long, default_value_t = 1.0, value_parser = parse_strength)]
    pub wind_shading: f32,
}

pub(crate) fn parse_on_off(s: &str) -> Result<bool, String> {
    match s {
        "on" | "true" | "1" => Ok(true),
        "off" | "false" | "0" => Ok(false),
        _ => Err(format!("{s:?}: expected on or off")),
    }
}

fn parse_time(s: &str) -> Result<f32, String> {
    let v = parse_finite(s)?;
    if v >= 0.0 {
        Ok(v)
    } else {
        Err(format!("{v} is below 0"))
    }
}

fn parse_strength(s: &str) -> Result<f32, String> {
    let v = parse_finite(s)?;
    if (0.0..=4.0).contains(&v) {
        Ok(v)
    } else {
        Err(format!("{v} is outside 0..=4"))
    }
}

fn parse_speed(s: &str) -> Result<f32, String> {
    let v = parse_finite(s)?;
    if (0.0..=100.0).contains(&v) {
        Ok(v)
    } else {
        Err(format!("{v} is outside 0..=100 m/s"))
    }
}

impl WindArgs {
    /// `base` (the pack's wind over the generator's) with the given flags
    /// applied.
    pub fn settings(&self, base: WindSettings) -> WindSettings {
        let mut s = base;
        if let Some(d) = self.wind_dir {
            s.direction_deg = d.rem_euclid(360.0);
        }
        if let Some(v) = self.wind_speed {
            s.speed = v;
        }
        if let Some(v) = self.wind_gust {
            s.gust = v;
        }
        s
    }
}

/// How this machine draws the wind (presentation only, rules, saves or
/// state hashes).
#[derive(Debug)]
pub(crate) struct WindView {
    /// Draw the wind at all (`--wind`, the F1 overlay's "draw the wind").
    pub on: bool,
    /// Foliage albedo shading strength.
    pub shading: f32,
    /// Draw the foliage sway (`--sway`, the settings menu's "foliage
    /// animation"; only while the wind is drawn).
    pub sway_on: bool,
    /// This frame's sway ([`WindView::present`]): what the renderer
    /// draws and the pick traces.
    pub sway: SwayParams,
}

impl WindView {
    /// The view the flags ask for.
    pub(crate) fn new(a: &WindArgs) -> Self {
        Self {
            on: a.wind,
            shading: a.wind_shading,
            sway_on: a.sway.unwrap_or(true),
            sway: SwayParams::OFF,
        }
    }

    /// This frame's foliage sway at presentation time `time_s` with the
    /// pack's `settings` ([`SwayParams::OFF`] while the wind or the sway
    /// is not drawn).
    pub(crate) fn present(&mut self, world: &World, settings: &SwaySettings, time_s: f64) {
        self.sway = if self.on && self.sway_on {
            SwayParams::new(&world.wind, settings, time_s)
        } else {
            SwayParams::OFF
        };
    }

    /// One frame of the wind's CPU side: expire emitters whose envelope
    /// ended.
    pub(crate) fn update(&mut self, world: &mut World) {
        Emitters::expire(&mut world.wind, world.clock.step);
    }

    /// The overlay's wind line at presentation time `time_s`: the wind of
    /// the moment (the slow cycle's), the settings and what fire reads.
    pub(crate) fn overlay_line(&self, world: &World, time_s: f64) -> String {
        if !self.on {
            return "wind: not drawn".into();
        }
        let (s, p) = (&world.wind.settings, world.wind.prevailing());
        let now = world.wind.now(time_s);
        let deg = now.direction.y.atan2(now.direction.x).to_degrees();
        format!(
            "wind: {:.0} deg {:.1} m/s, gusts {:.1} (x{:.2} of {:.0} deg {:.1} m/s; fire: sector {}, {:.2} m/s), {} emitters",
            deg.rem_euclid(360.0),
            now.speed,
            now.gust,
            now.strength,
            s.direction_deg,
            s.speed,
            p.sector,
            p.speed_m_s(),
            world.wind.emitters.len()
        )
    }

    /// The renderer's wind term for `world` at presentation time
    /// `time_s` ([`WindUniform::OFF`] when the wind is not drawn).
    pub(crate) fn uniform(&self, world: &World, time_s: f64) -> WindUniform {
        if !self.on {
            return WindUniform::OFF;
        }
        WindUniform::new(&world.wind, time_s, self.shading)
    }
}

/// Presentation time of the interactive app: the world clock plus the
/// share of a step real time is past it (`Scene::ahead`, at most one
/// step: a world that stands holds its animations).
pub(crate) fn presentation_time(world: &World, ahead: f64) -> f64 {
    world.clock.seconds() + ahead.clamp(0.0, 1.0) / lithium_core::clock::STEPS_PER_SECOND as f64
}

/// A gust item: the content pack's gust `name` (or its first) at the
/// crosshair (the `blast` default: 6 m reach, 12 m/s, a quarter-second
/// build, half a second strong, a second to fade), issued as a
/// [`lithium_core::CommandKind::Gust`]: it sways the grass and, through
/// wind drag, pushes objects, so replays and peers see it.
pub(crate) fn blast(
    scene: &mut crate::scene::Scene,
    edit: &mut crate::editing::EditTool,
    name: &str,
) {
    let Some(p) = edit.pick else {
        edit.status = "gust: no terrain under the crosshair".into();
        return;
    };
    let Some(preset) = edit.gusts.get(name).or_else(|| edit.gusts.iter().next()) else {
        edit.status = "gust: the content pack has no gusts".into();
        return;
    };
    let gust = preset.command(p.point);
    edit.status = match edit
        .history
        .issue(&mut scene.world, lithium_core::CommandKind::Gust(gust))
    {
        Ok(None) => "gust sent".into(),
        Ok(Some(lithium_core::CommandOutcome::Gust(id))) => {
            format!(
                "gust {} at {:.1}",
                id - lithium_core::command::gust::GUST_ID_BASE,
                p.point
            )
        }
        Ok(Some(_)) => "gust".into(),
        Err(e) => format!("gust: {e}"),
    };
}
