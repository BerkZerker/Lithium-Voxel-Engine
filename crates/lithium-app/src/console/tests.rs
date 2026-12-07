//! The console's input line: history, Tab, the log; the client's
//! commands on an offscreen host.

use std::time::Instant;

use lithium_core::console::{Console, ConsoleWorld};

use super::{ConsoleState, Host, LineKind};

/// A console with the world built-ins over a palette (no scene needed
/// for the input line's logic).
fn state() -> ConsoleState {
    let mut world: Console<dyn ConsoleWorld> = Console::new();
    lithium_core::console::register_world_commands(&mut world, &lithium_core::testutil::palette())
        .expect("registers");
    let mut c: Console<dyn Host> = Console::new();
    c.adopt(world, |h: &mut super::Dyn| h.as_world())
        .expect("adopts");
    ConsoleState::new(c, Vec::new())
}

#[test]
fn history_walks_back_and_returns_to_the_draft() {
    let mut s = state();
    s.open();
    for line in ["time set noon", "time stop", "time stop", "  "] {
        s.input = line.into();
        s.take_line();
    }
    // Repeats and blank lines are not kept.
    s.input = "time q".into();
    s.history_up();
    assert_eq!(s.input, "time stop");
    s.history_up();
    assert_eq!(s.input, "time set noon");
    s.history_up();
    assert_eq!(s.input, "time set noon", "the oldest stays");
    s.history_down();
    assert_eq!(s.input, "time stop");
    s.history_down();
    assert_eq!(s.input, "time q", "back to what was typed");
    assert!(s.cursor_end);
}

#[test]
fn tab_completes_fills_prefixes_and_cycles() {
    let mut s = state();
    s.open();
    s.input = "ti".into();
    s.tab();
    assert_eq!(s.input, "time ");
    assert!(s.candidates.is_empty());
    s.tab();
    assert_eq!(s.input, "time ", "five sub-commands share nothing");
    assert_eq!(s.candidates, ["add", "query", "set", "start", "stop"]);
    s.input = "time st".into();
    s.candidates.clear();
    s.tab();
    assert_eq!(s.input, "time st");
    assert_eq!(s.candidates, ["start", "stop"]);
    // A second Tab with nothing more in common takes the first.
    s.tab();
    assert_eq!(s.input, "time start ");
    s.input = "/time set mid".into();
    s.tab();
    assert_eq!(s.input, "time set midnight ", "a typed slash is dropped");
    s.input = "fill ~ ~ ~ ".into();
    s.tab();
    assert_eq!(s.input, "fill ~ ~ ~ ~ ");
}

#[test]
fn the_log_echoes_and_keeps_errors_apart() {
    let mut s = state();
    let now = Instant::now();
    s.report("time set noon", &Ok("time set to 12:00".into()), now);
    s.report("/nope", &Err("unknown command /nope".into()), now);
    let kinds: Vec<(LineKind, &str)> = s.log.iter().map(|l| (l.kind, l.text.as_str())).collect();
    assert_eq!(
        kinds,
        [
            (LineKind::Echo, "/time set noon"),
            (LineKind::Output, "time set to 12:00"),
            (LineKind::Echo, "/nope"),
            (LineKind::Error, "unknown command /nope"),
        ]
    );
    assert!(s.visible(now));
    assert!(!s.visible(now + super::SHOWN * 2));
    for i in 0..200 {
        s.push(LineKind::Output, &format!("{i}"), now);
    }
    assert_eq!(s.log.len(), super::LOG_LINES);
    assert_eq!(s.log.back().map(|l| l.text.as_str()), Some("199"));
}

/// A host with the app's player view, as the window has it.
struct TestHost {
    scene: crate::scene::Scene,
    view: crate::player::PlayerView,
    walking: bool,
}

impl ConsoleWorld for TestHost {
    fn world(&mut self) -> &mut lithium_core::World {
        &mut self.scene.world
    }
    fn origin(&self) -> glam::DVec3 {
        let feet = self.view.state(&self.scene).map(|(_, t)| t.position);
        super::origin(&self.scene, feet)
    }
    fn resume_day_length(&mut self) -> &mut u32 {
        &mut self.scene.day.resume_s
    }
}

impl Host for TestHost {
    fn as_world(&mut self) -> &mut (dyn ConsoleWorld + 'static) {
        self
    }
    fn scene(&mut self) -> &mut crate::scene::Scene {
        &mut self.scene
    }
    fn player(&self) -> Option<lithium_entity::EntityId> {
        self.view.id
    }
    fn walking(&mut self) -> Option<&mut bool> {
        Some(&mut self.walking)
    }
    fn give(&mut self, _: usize) -> Result<String, String> {
        Err("no hotbar".into())
    }
    fn saves_dir(&self) -> std::path::PathBuf {
        std::env::temp_dir()
    }
    fn save_path(&self) -> std::path::PathBuf {
        std::env::temp_dir().join("lithium-console-test.lith")
    }
    fn save_to(&mut self, _: std::path::PathBuf) -> Result<String, String> {
        Err("not in this test".into())
    }
    fn load_from(&mut self, _: std::path::PathBuf) -> Result<String, String> {
        Err("not in this test".into())
    }
}

/// A one-level scene of the default pack whose window is stone below
/// y = 0, the camera at the origin.
fn flat_scene() -> crate::scene::Scene {
    use clap::Parser;
    #[derive(Parser)]
    struct TestCli {
        #[command(flatten)]
        render: crate::cli::RenderArgs,
    }
    let args = TestCli::parse_from([
        "lithium",
        "--levels",
        "1",
        "--brick-capacity",
        "4000",
        "--stream-threads",
        "1",
        "--seed",
        "1",
    ])
    .render;
    let mut s = crate::scene::Scene::build_fixed(&args).expect("scene");
    s.camera = lithium_render::Camera::new(glam::DVec3::new(0.0, 1.63, 0.0), 0.0, 0.0);
    let w = &mut s.world;
    w.recenter_all(glam::DVec3::ZERO, &mut Vec::new());
    let coords: Vec<glam::IVec3> = w.levels[0].window_coords().collect();
    for c in coords {
        let p = if c.y < 0 {
            lithium_core::PackedChunk::uniform(lithium_core::testutil::mat::STONE)
        } else {
            lithium_core::PackedChunk::empty()
        };
        w.insert_packed(0, c, &p).expect("room");
    }
    s
}

/// Console lines typed during a recorded session (the client's /tp,
/// /fly, /walk and the engine's /time and /fill) reach the world only
/// as commands: a replay of the log into a fresh scene, without the
/// console, agrees at every step.
#[test]
fn console_lines_replay_headless() {
    use lithium_core::Session;
    use lithium_core::object::physics::PhysicsSettings;
    let script = [
        (3, "/time set noon"),
        (10, "/tp ~ ~3 ~2"),
        (11, "/fly"),
        (40, "/fill 1 0 1 2 1 2 stone"),
        (60, "/walk"),
        (70, "time add 1.5"),
    ];
    let mut s = flat_scene();
    s.world.log.start();
    let mut view = crate::player::PlayerView::default();
    view.attach(&mut s).expect("player");
    s.session.hash_steps = true;
    let registry = super::registry(&s);
    let mut host = TestHost {
        scene: s,
        view,
        walking: true,
    };
    let keys = crate::fly::FlyController::default();
    for step in 0..120 {
        for (at, line) in &script {
            if *at == step {
                super::run(&registry, &mut host, line).unwrap_or_else(|e| panic!("{line}: {e}"));
            }
        }
        let walking = host.walking;
        host.view.send(&mut host.scene, &keys, walking);
        let s = &mut host.scene;
        s.session.advance(&mut s.world, 1);
    }
    let feet = host.view.feet(&host.scene);
    assert!(feet.is_some(), "walking again at the end");
    let log = host.scene.world.log.take();
    let hashes = std::mem::take(&mut host.scene.session.step_hashes);
    let mut r = flat_scene();
    let mut rs = Session::replay(PhysicsSettings::default(), log);
    rs.entities = r.session.entities.take();
    rs.ticks = r.session.ticks.take();
    rs.hash_steps = true;
    rs.advance(&mut r.world, 120);
    rs.apply_due(&mut r.world);
    assert_eq!(rs.replay_errors, 0);
    assert_eq!(rs.step_hashes, hashes, "the replay agrees step by step");
    assert_eq!(r.world.state_hash(), host.scene.world.state_hash());
    let vpm = lithium_core::consts::VOXELS_PER_METER as i32;
    let stone = r.world.materials.id_of("stone");
    assert_eq!(
        Some(r.world.get_voxel(0, glam::IVec3::new(vpm + 1, 1, vpm + 1))),
        stone
    );
}
