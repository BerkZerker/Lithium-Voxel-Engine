//! The engine's console commands on the world: `/time`, `/weather` and
//! `/fill`. Each change is a world command issued through
//! [`World::issue`] (`SetTime`, `SetDayLength`, `SetWeather`, `Edit`), so
//! it is logged, recorded and replayed like a key press or a brush
//! stroke, and a client's goes to the server like any request.

use glam::DVec3;

use super::{Arg, Args, CommandSpec, Console, RegisterError};
use crate::clock::{DayPhase, STEPS_PER_SECOND};
use crate::command::{CommandKind, FixedEdit};
use crate::edit::Edit;
use crate::materials::MaterialRegistry;
use crate::wind::{MAX_WEATHER_S, STORM_RAMP, WeatherCommand, WeatherKind};
use crate::world::World;

/// Most cubic metres one `/fill` may cover (16 m on a side; a brush's
/// largest sphere is about 2100).
pub const MAX_FILL_M3: f64 = 4096.0;

/// The named hours of `/time set`, at hours that read as expected under
/// the default sun (night is full dark, not dusk).
const NAMED_HOURS: [(&str, f64); 6] = [
    ("sunrise", 6.0),
    ("day", 7.0),
    ("noon", 12.0),
    ("sunset", 18.0),
    ("night", 21.0),
    ("midnight", 0.0),
];

/// What the world's console commands need from the context they run in.
pub trait ConsoleWorld {
    /// The world the commands change.
    fn world(&mut self) -> &mut World;
    /// Where `~` coordinates start: the issuer's feet (or the camera
    /// without a player).
    fn origin(&self) -> DVec3;
    /// The day length in seconds `/time start` restarts a stopped day
    /// with; `/time stop` stores the running length here.
    fn resume_day_length(&mut self) -> &mut u32;
}

/// Register `/time`, `/weather` and `/fill` (its materials from `materials`, the
/// pack's, for completion and checking) in `console`.
pub fn register_world_commands<C: ConsoleWorld + ?Sized + 'static>(
    console: &mut Console<C>,
    materials: &MaterialRegistry,
) -> Result<(), RegisterError> {
    let names: Vec<&str> = NAMED_HOURS.iter().map(|(n, _)| *n).collect();
    let spec = CommandSpec::new(
        "time",
        "set, move, stop, start or read the time of day (hours 0 to 24)",
    )
    .form(vec![Arg::literal("set"), Arg::choice("name", &names)])
    .form(vec![Arg::literal("set"), Arg::float("hour", 0.0, 24.0)])
    .form(vec![
        Arg::literal("add"),
        Arg::float("hours", -240.0, 240.0),
    ])
    .form(vec![Arg::literal("stop")])
    .form(vec![Arg::literal("start")])
    .form(vec![Arg::literal("query")]);
    console.register(spec, |c: &mut C, a: &Args| time(c, a))?;

    let lasting = || {
        vec![
            Arg::int("seconds", 1, MAX_WEATHER_S as i64).optional(),
            Arg::int("ramp", 0, MAX_WEATHER_S as i64 / 2).optional(),
        ]
    };
    let spec = CommandSpec::new(
        "weather",
        "blow a storm or clear the weather for some seconds (the wind turns over the ramp, seconds; both default to the pack's storms), or read it",
    )
    .form([vec![Arg::literal("storm")], lasting()].concat())
    .form([vec![Arg::literal("clear")], lasting()].concat())
    .form(vec![Arg::literal("query")])
    .form(Vec::new());
    console.register(spec, |c: &mut C, a: &Args| weather(c, a))?;

    let mut mats: Vec<&str> = (0..=u8::MAX).filter_map(|id| materials.name(id)).collect();
    mats.sort_unstable();
    mats.dedup();
    let spec = CommandSpec::new(
        "fill",
        "fill the box between two corners with a material (air clears; keep only fills air, liquid and ground cover)",
    )
    .form(vec![
        Arg::coords("from"),
        Arg::coords("to"),
        Arg::choice("material", &mats),
        Arg::choice("mode", &["replace", "keep"]).optional(),
    ]);
    console.register(spec, |c: &mut C, a: &Args| fill(c, a))?;
    Ok(())
}

/// "18:30".
fn clock(hour: f64) -> String {
    let minutes = (hour * 60.0).round() as u32 % (24 * 60);
    format!("{:02}:{:02}", minutes / 60, minutes % 60)
}

fn issue(world: &mut World, kind: CommandKind) -> Result<(), String> {
    match world.issue(kind) {
        Ok(_) => Ok(()),
        Err(e) => Err(e.to_string()),
    }
}

fn time<C: ConsoleWorld + ?Sized>(c: &mut C, a: &Args) -> Result<String, String> {
    let hour = if let Some(name) = a.str("name") {
        NAMED_HOURS
            .iter()
            .find(|(n, _)| *n == name)
            .map(|(_, h)| *h)
    } else if a.has("set") {
        a.float("hour")
    } else if a.has("add") {
        let now = c.world().clock.hour();
        a.float("hours").map(|h| (now + h).rem_euclid(24.0))
    } else {
        None
    };
    if let Some(h) = hour {
        issue(
            c.world(),
            CommandKind::SetTime {
                hour: DayPhase::from_hours(h),
            },
        )?;
        return Ok(format!("time set to {}", clock(c.world().clock.hour())));
    }
    let running = c.world().clock.day.day_length_s();
    if a.has("stop") {
        if running == 0 {
            return Ok("the time of day is already stopped".into());
        }
        *c.resume_day_length() = running;
        issue(c.world(), CommandKind::SetDayLength { seconds: 0 })?;
        return Ok(format!(
            "the time of day stopped at {}",
            clock(c.world().clock.hour())
        ));
    }
    if a.has("start") {
        if running > 0 {
            return Ok("the time of day is already running".into());
        }
        let seconds = (*c.resume_day_length()).max(1);
        issue(c.world(), CommandKind::SetDayLength { seconds })?;
        return Ok(format!(
            "the time of day runs again ({:.1} min days)",
            seconds as f64 / 60.0
        ));
    }
    let w = c.world();
    let state = if running == 0 {
        "stopped".to_owned()
    } else {
        format!("{:.1} min days", running as f64 / 60.0)
    };
    Ok(format!("time {}, {state}", clock(w.clock.hour())))
}

fn weather<C: ConsoleWorld + ?Sized>(c: &mut C, a: &Args) -> Result<String, String> {
    let w = c.world();
    let cycle = w.wind.settings.cycle;
    let kind = if a.has("storm") {
        WeatherKind::Storm
    } else if a.has("clear") {
        WeatherKind::Clear
    } else {
        return Ok(weather_now(w));
    };
    if kind == WeatherKind::Storm && cycle.storm_strength == 1.0 {
        return Err(
            "this pack's wind has no storms (wind.toml [cycle] storm_strength is 1)".into(),
        );
    }
    let seconds = a
        .int("seconds")
        .map_or(cycle.storm_s.round() as u32, |s| s as u32)
        .clamp(1, MAX_WEATHER_S);
    let ramp_s = a
        .int("ramp")
        .map_or((cycle.storm_s * STORM_RAMP).round() as u32, |r| r as u32)
        .min(seconds / 2);
    issue(
        w,
        CommandKind::SetWeather(WeatherCommand {
            kind,
            seconds,
            ramp_s,
        }),
    )?;
    Ok(match kind {
        WeatherKind::Storm => format!("a storm blows for {seconds} s (rising over {ramp_s} s)"),
        WeatherKind::Clear => format!("the weather clears for {seconds} s (over {ramp_s} s)"),
    })
}

/// `/weather`: the wind of the moment and what blows it.
fn weather_now(w: &World) -> String {
    let step = w.clock.step;
    let sps = STEPS_PER_SECOND as u64;
    let now = w.wind.now(step as f64 / sps as f64);
    let (s, x) = (&w.wind.settings, &w.wind.weather);
    let what = match x.kind.filter(|_| x.is_on(step)) {
        Some(WeatherKind::Storm) => {
            format!("a storm by command, {} s left", (x.until - step) / sps)
        }
        Some(WeatherKind::Clear) => format!("clear by command, {} s left", (x.until - step) / sps),
        None => match s.cycle.storm_spell(s.seed, step) {
            Some((start, end)) if step >= start => {
                format!("a storm, {} s left", (end - step) / sps)
            }
            Some((start, _)) => format!("no storm, the next in {} s", (start - step) / sps),
            None => "no storms in this pack".into(),
        },
    };
    format!("wind {:.1} m/s (x{:.2}): {what}", now.speed, now.strength)
}

fn fill<C: ConsoleWorld + ?Sized>(c: &mut C, a: &Args) -> Result<String, String> {
    let origin = c.origin();
    let (Some(from), Some(to), Some(name)) = (a.coords("from"), a.coords("to"), a.str("material"))
    else {
        return Err("fill: missing arguments".into());
    };
    let (p, q) = (from.resolve(origin), to.resolve(origin));
    let (min, max) = (p.min(q), p.max(q));
    let size = max - min;
    if size.min_element() <= 0.0 {
        return Err("the box is empty: the corners must differ on every axis".into());
    }
    let volume = size.x * size.y * size.z;
    if volume > MAX_FILL_M3 {
        return Err(format!(
            "the box is {volume:.0} m³; at most {MAX_FILL_M3:.0} m³ at once"
        ));
    }
    let world = c.world();
    let material = world
        .materials
        .id_of(name)
        .ok_or_else(|| format!("unknown material `{name}`"))?;
    let edit = FixedEdit::from_edit(&Edit::Box { min, max, material });
    let edit = if a.str("mode") == Some("keep") {
        edit
    } else {
        edit.replacing()
    };
    issue(world, CommandKind::Edit(edit))?;
    Ok(format!(
        "filled {volume:.1} m³ from {min:.2} to {max:.2} with {name}"
    ))
}
