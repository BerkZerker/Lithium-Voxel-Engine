//! Console tests: the parser and its errors, relative coordinates, tab
//! completion, the registry's rules, the world built-ins and a replay of
//! console-issued commands.

use glam::{DVec3, IVec3, UVec3};

use super::*;
use crate::config::{LevelConfig, WorldConfig};
use crate::testutil::mat::STONE;
use crate::{PackedChunk, Session, World};

/// A test context: a counter the handlers bump, and a world for the
/// built-ins.
struct Ctx {
    world: World,
    feet: DVec3,
    resume: u32,
    calls: Vec<String>,
}

impl ConsoleWorld for Ctx {
    fn world(&mut self) -> &mut World {
        &mut self.world
    }
    fn origin(&self) -> DVec3 {
        self.feet
    }
    fn resume_day_length(&mut self) -> &mut u32 {
        &mut self.resume
    }
}

/// One level of 4^3 chunks (16 m), stone below y = 0, all loaded.
fn world() -> World {
    let mut w = crate::testutil::world(WorldConfig::from_levels(vec![LevelConfig {
        dims: UVec3::splat(4),
        max_trace_distance: f32::INFINITY,
    }]));
    let coords: Vec<IVec3> = w.levels[0].window_coords().collect();
    for c in coords {
        let p = if c.y < 0 {
            PackedChunk::uniform(STONE)
        } else {
            PackedChunk::empty()
        };
        w.insert_packed(0, c, &p).expect("room");
    }
    w
}

fn ctx() -> Ctx {
    Ctx {
        world: world(),
        feet: DVec3::new(1.0, 0.0, -1.0),
        resume: 1440,
        calls: Vec::new(),
    }
}

/// A console with a test command `give` and the world built-ins.
fn console() -> Console<Ctx> {
    let mut c = Console::new();
    let give = CommandSpec::new("give", "put an item on the hotbar")
        .form(vec![
            Arg::choice("item", &["stone", "stick", "torch"]),
            Arg::int("count", 1, 64).optional(),
        ])
        .form(vec![Arg::literal("all")]);
    c.register(give, |ctx: &mut Ctx, a: &Args| {
        let line = match a.form {
            0 => format!(
                "{} x{}",
                a.str("item").unwrap_or(""),
                a.int("count").unwrap_or(1)
            ),
            _ => "all".to_owned(),
        };
        ctx.calls.push(line.clone());
        Ok(line)
    })
    .expect("registers");
    let tp = CommandSpec::new("tp", "teleport").form(vec![Arg::coords("to")]);
    c.register(tp, |ctx: &mut Ctx, a: &Args| {
        let to = a.coords("to").ok_or("no coords")?.resolve(ctx.feet);
        ctx.feet = to;
        Ok(format!("{to}"))
    })
    .expect("registers");
    let say = CommandSpec::new("say", "say something")
        .form(vec![Arg::bool("loud"), Arg::text("message")]);
    c.register(say, |_: &mut Ctx, a: &Args| {
        Ok(format!(
            "{}{}",
            a.str("message").unwrap_or(""),
            if a.bool("loud") == Some(true) {
                "!"
            } else {
                ""
            }
        ))
    })
    .expect("registers");
    let materials = crate::testutil::palette();
    register_world_commands(&mut c, &materials).expect("registers");
    c
}

#[test]
fn lines_parse_into_typed_arguments() {
    let c = console();
    let mut x = ctx();
    assert_eq!(c.run(&mut x, "/give stone 12").unwrap(), "stone x12");
    // The slash is optional, the optional argument may be left out.
    assert_eq!(c.run(&mut x, "  give torch").unwrap(), "torch x1");
    assert_eq!(c.run(&mut x, "/give all").unwrap(), "all");
    assert_eq!(x.calls, ["stone x12", "torch x1", "all"]);
    // Text takes the rest of the line as typed; quotes group a word.
    assert_eq!(
        c.run(&mut x, "/say on hello   there \"you\"").unwrap(),
        "hello   there \"you\"!"
    );
    assert_eq!(c.run(&mut x, "/say \"off\" hi").unwrap(), "hi");
    let p = c.prepare("/give stick 3").unwrap();
    assert_eq!(p.args().form, 0);
    assert_eq!(p.args().int("count"), Some(3));
    assert!(!p.args().has("all"));
}

#[test]
fn bad_lines_say_what_is_wrong() {
    let c = console();
    let mut x = ctx();
    assert_eq!(c.run(&mut x, "/"), Err(ConsoleError::Empty));
    assert_eq!(c.run(&mut x, "   "), Err(ConsoleError::Empty));
    assert!(matches!(
        c.run(&mut x, "/say on \"open"),
        Err(ConsoleError::Syntax(_))
    ));
    match c.run(&mut x, "/giv stone") {
        Err(ConsoleError::Unknown { name, suggestion }) => {
            assert_eq!(name, "giv");
            assert_eq!(suggestion.as_deref(), Some("give"));
        }
        other => panic!("{other:?}"),
    }
    let e = c.run(&mut x, "/give stone 65").unwrap_err();
    let ConsoleError::Usage { message, usage } = &e else {
        panic!("{e:?}");
    };
    assert_eq!(message, "<count> must be 1 to 64, not 65");
    assert_eq!(usage, &["/give <stone|stick|torch> [count]", "/give all"]);
    assert!(e.to_string().contains("usage: /give"), "{e}");
    let e = c.run(&mut x, "/give dirt").unwrap_err();
    assert!(e.to_string().starts_with("unknown item `dirt`"), "{e}");
    let e = c.run(&mut x, "/give stone 2 3").unwrap_err();
    assert!(e.to_string().starts_with("unexpected `3`"), "{e}");
    let e = c.run(&mut x, "/tp 1 2").unwrap_err();
    assert!(e.to_string().starts_with("<to: x y z> needs three"), "{e}");
    let e = c.run(&mut x, "/tp 1 nan 2").unwrap_err();
    assert!(e.to_string().starts_with("bad coordinate `nan`"), "{e}");
    assert!(x.calls.is_empty(), "nothing ran");
}

#[test]
fn relative_coordinates_start_at_the_issuer() {
    let c = console();
    let mut x = ctx();
    c.run(&mut x, "/tp ~ ~10 ~-0.5").unwrap();
    assert_eq!(x.feet, DVec3::new(1.0, 10.0, -1.5));
    c.run(&mut x, "/tp 5 ~ -2.25").unwrap();
    assert_eq!(x.feet, DVec3::new(5.0, 10.0, -2.25));
    assert_eq!(
        Coord::parse("~"),
        Some(Coord {
            relative: true,
            value: 0.0
        })
    );
    assert_eq!(Coord::parse("~1e2").map(|c| c.value), Some(100.0));
    assert_eq!(Coord::parse("~x"), None);
    assert_eq!(Coord::parse("inf"), None);
}

#[test]
fn tab_completes_names_and_arguments() {
    let c = console();
    let names = |line: &str| c.complete(line).candidates;
    assert_eq!(
        names("/"),
        ["fill", "give", "help", "say", "time", "tp", "weather"]
    );
    assert_eq!(names("/t"), ["time", "tp"]);
    let comp = c.complete("/ti");
    assert_eq!(
        (comp.start, comp.candidates.as_slice()),
        (1, &["time".to_owned()][..])
    );
    assert_eq!(names("/time "), ["add", "query", "set", "start", "stop"]);
    assert_eq!(names("/time s"), ["set", "start", "stop"]);
    assert_eq!(c.complete("/time s").common_prefix(), "s");
    assert_eq!(c.complete("/time st").common_prefix(), "st");
    assert_eq!(
        names("/time set "),
        ["day", "midnight", "night", "noon", "sunrise", "sunset"]
    );
    assert_eq!(names("/time set n"), ["night", "noon"]);
    assert!(names("/time add ").is_empty(), "a number has no words");
    assert_eq!(names("/give "), ["all", "stick", "stone", "torch"]);
    assert!(names("/give all ").is_empty());
    assert_eq!(names("/say "), ["false", "true"]);
    assert!(names("/say on ").is_empty(), "text is free");
    // Each of the three numbers offers ~; past them the next argument.
    assert_eq!(names("/tp "), ["~"]);
    assert_eq!(names("/tp 1 "), ["~"]);
    assert_eq!(names("/fill ~ ~ ~ ~4 ~4 ~4 sn"), ["snow"]);
    assert_eq!(
        names("/fill ~ ~ ~ ~4 ~4 ~4 stone"),
        ["stone", "stone_cracked", "stone_shattered"]
    );
    assert_eq!(names("/fill 0 0 0 1 1 1 stone "), ["keep", "replace"]);
    assert_eq!(names("/help t"), ["time", "tp"]);
    assert!(names("/nope ").is_empty());
    let comp = c.complete("/time set mi");
    assert_eq!(comp.start, 10);
    assert_eq!(comp.candidates, ["midnight"]);
    assert_eq!(
        c.hint("/give st"),
        ["/give <stone|stick|torch> [count]", "/give all"]
    );
}

#[test]
fn the_registry_refuses_bad_declarations() {
    let mut c: Console<Ctx> = Console::new();
    let ok = |_: &mut Ctx, _: &Args| Ok(String::new());
    assert_eq!(
        c.register(CommandSpec::new("Bad", ""), ok),
        Err(RegisterError::BadName("Bad".into()))
    );
    assert_eq!(
        c.register(CommandSpec::new("help", ""), ok),
        Err(RegisterError::Duplicate("help".into()))
    );
    c.register(CommandSpec::new("game:ping", "pong"), ok)
        .unwrap();
    assert_eq!(
        c.register(CommandSpec::new("game:ping", ""), ok),
        Err(RegisterError::Duplicate("game:ping".into()))
    );
    let late = CommandSpec::new("a", "").form(vec![Arg::word("x").optional(), Arg::word("y")]);
    assert!(matches!(
        c.register(late, ok),
        Err(RegisterError::BadForm(..))
    ));
    let text = CommandSpec::new("b", "").form(vec![Arg::text("x"), Arg::word("y")]);
    assert!(matches!(
        c.register(text, ok),
        Err(RegisterError::BadForm(..))
    ));
    // A command without forms takes no arguments.
    let mut x = ctx();
    assert_eq!(c.run(&mut x, "/game:ping"), Ok(String::new()));
    assert!(c.run(&mut x, "/game:ping 1").is_err());
    assert_eq!(c.names(), ["game:ping", "help"]);
}

#[test]
fn help_lists_commands_and_shows_one() {
    let c = console();
    let mut x = ctx();
    let all = c.run(&mut x, "/help").unwrap();
    assert!(all.contains("/give - put an item on the hotbar"), "{all}");
    assert!(all.contains("/time - "), "{all}");
    let one = c.run(&mut x, "/help /time").unwrap();
    assert!(
        one.starts_with("/time set <sunrise|day|noon|sunset|night|midnight>\n/time set <hour>")
    );
    assert!(matches!(
        c.run(&mut x, "/help nope"),
        Err(ConsoleError::Unknown { .. })
    ));
}

#[test]
fn adopted_commands_run_on_the_projected_context() {
    struct Outer {
        inner: Ctx,
    }
    let mut world_cmds: Console<dyn ConsoleWorld> = Console::new();
    register_world_commands(&mut world_cmds, &crate::testutil::palette()).unwrap();
    let mut c: Console<Outer> = Console::new();
    c.adopt(world_cmds, |o: &mut Outer| {
        &mut o.inner as &mut dyn ConsoleWorld
    })
    .unwrap();
    let mut o = Outer { inner: ctx() };
    c.run(&mut o, "/time set 18.5").unwrap();
    assert!((o.inner.world.clock.hour() - 18.5).abs() < 1e-6);
}

#[test]
fn time_commands_change_the_day() {
    let c = console();
    let mut x = ctx();
    x.world.clock.day = crate::clock::DayCycle::new(0, crate::DayPhase::from_hours(9.0), 1440);
    assert_eq!(
        c.run(&mut x, "/time set noon").unwrap(),
        "time set to 12:00"
    );
    assert_eq!(
        c.run(&mut x, "/time add -13.5").unwrap(),
        "time set to 22:30"
    );
    assert_eq!(
        c.run(&mut x, "/time stop").unwrap(),
        "the time of day stopped at 22:30"
    );
    assert_eq!(x.resume, 1440);
    assert!(!x.world.clock.day.is_running());
    assert_eq!(c.run(&mut x, "/time query").unwrap(), "time 22:30, stopped");
    c.run(&mut x, "/time start").unwrap();
    assert_eq!(x.world.clock.day.day_length_s(), 1440);
    assert!(c.run(&mut x, "/time set 25").is_err());
}

/// The test world's wind with the pack's storms (TFL's numbers).
fn stormy(w: &mut World) {
    let c = &mut w.wind.settings.cycle;
    (c.storm_every_s, c.storm_s, c.storm_strength) = (600.0, 120.0, 4.5);
}

#[test]
fn weather_commands_blow_and_clear_storms() {
    let c = console();
    let mut x = ctx();
    assert!(
        c.run(&mut x, "/weather storm").is_err(),
        "no storms in the pack"
    );
    assert_eq!(
        c.run(&mut x, "/weather").unwrap(),
        "wind 3.0 m/s (x1.00): no storms in this pack"
    );
    stormy(&mut x.world);
    x.world.log.start();
    assert_eq!(
        c.run(&mut x, "/weather storm").unwrap(),
        "a storm blows for 120 s (rising over 30 s)"
    );
    let sps = crate::clock::STEPS_PER_SECOND as u64;
    x.world.clock.step += 60 * sps;
    assert_eq!(
        c.run(&mut x, "/weather query").unwrap(),
        "wind 13.5 m/s (x4.50): a storm by command, 60 s left"
    );
    assert_eq!(
        c.run(&mut x, "/weather clear 40 100").unwrap(),
        "the weather clears for 40 s (over 20 s)"
    );
    x.world.clock.step += 20 * sps;
    assert!(
        c.run(&mut x, "/weather")
            .unwrap()
            .starts_with("wind 3.0 m/s (x1.00): clear by command, 20 s left")
    );
    assert_eq!(x.world.log.len(), 2, "two logged weather commands");
    assert!(c.run(&mut x, "/weather storm 0").is_err());
    assert!(c.run(&mut x, "/weather rain").is_err());
}

#[test]
fn fill_writes_a_box_through_the_edit_command() {
    let c = console();
    let mut x = ctx();
    x.world.log.start();
    // From the feet (1, 0, -1): a 2 x 1 x 2 m box of stone above ground.
    let out = c.run(&mut x, "/fill ~ ~ ~ ~2 ~1 ~-2 stone").unwrap();
    assert!(out.starts_with("filled 4.0 m³"), "{out}");
    let vpm = crate::consts::VOXELS_PER_METER as i32;
    assert_eq!(
        x.world.get_voxel(0, IVec3::new(vpm + 1, 1, -vpm - 1)),
        STONE
    );
    assert_eq!(
        x.world.get_voxel(0, IVec3::new(3 * vpm + 1, 1, -vpm - 1)),
        0
    );
    assert_eq!(x.world.log.len(), 1, "one logged edit command");
    // Air clears; keep leaves solid voxels alone.
    c.run(&mut x, "/fill 1 0 -1 3 1 -3 air").unwrap();
    assert_eq!(x.world.get_voxel(0, IVec3::new(vpm + 1, 1, -vpm - 1)), 0);
    c.run(&mut x, "/fill 0 -1 0 2 1 2 dirt keep").unwrap();
    assert_eq!(x.world.get_voxel(0, IVec3::new(1, -2, 1)), STONE);
    assert!(
        c.run(&mut x, "/fill 0 0 0 0 4 4 stone").is_err(),
        "flat box"
    );
    assert!(
        c.run(&mut x, "/fill 0 0 0 40 40 40 stone").is_err(),
        "too big"
    );
    let far = c.run(&mut x, "/fill 500 0 0 501 1 1 stone").unwrap_err();
    assert!(far.to_string().contains("not loaded"), "{far}");
}

/// Lines typed into the console become world commands in the log; a
/// replay of the log from a fresh world reaches the same state hash at
/// every step, without the console.
#[test]
fn console_commands_record_and_replay() {
    let c = console();
    let script = [
        (5, "/time set night"),
        (12, "/fill ~ ~ ~ ~1.5 ~2 ~1.5 stone"),
        (20, "/time stop"),
        (31, "/fill 0 -1 0 1 1 1 air"),
        (44, "/time add 3.25"),
        (50, "/time start"),
        (60, "/weather storm 30 5"),
        (70, "/weather clear 10 0"),
    ];
    let mut a = ctx();
    stormy(&mut a.world);
    a.world.log.start();
    let mut sa = Session::default();
    sa.hash_steps = true;
    for step in 0..80 {
        for (at, line) in &script {
            if *at == step {
                c.run(&mut a, line)
                    .unwrap_or_else(|e| panic!("{line}: {e}"));
            }
        }
        sa.advance(&mut a.world, 1);
    }
    assert_eq!(a.world.log.len(), script.len());
    let mut b = world();
    stormy(&mut b);
    let mut sb = Session::replay(Default::default(), a.world.log.take());
    sb.hash_steps = true;
    sb.advance(&mut b, 80);
    sb.apply_due(&mut b);
    assert_eq!(sb.replay_errors, 0);
    assert_eq!(sa.step_hashes, sb.step_hashes);
    assert_eq!(a.world.state_hash(), b.state_hash());
    assert_eq!(a.world.clock, b.clock);
    assert_eq!(a.world.wind, b.wind);
    assert!(b.wind.weather.kind.is_some());
}
