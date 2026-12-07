//! The walker, ported from the app's walking player (its tests carried
//! over at the fixed 1/120 s step), the input codec, flight and swimming.

use glam::{DVec3, IVec3, UVec3, Vec2, Vec3};
use lithium_core::config::{LevelConfig, WorldConfig};
use lithium_core::sweep::Sweep;
use lithium_core::testutil::mat::{GRASS_BLADE, STONE, WATER, WOOD};
use lithium_core::{ObjectState, PackedChunk, Session, World};

use super::*;
use crate::config::PlayerConfig;
use crate::walker::Walker;

const STEPS: u32 = STEPS_PER_SECOND;
const WIDTH: f32 = 0.6;

mod water;

fn config() -> PlayerConfig {
    PlayerConfig::from_toml("width_m = 0.6\nheight_m = 1.8").unwrap()
}

/// One player driven by the walker outside an entity system.
struct Rig {
    config: PlayerConfig,
    transform: Transform,
    player: PlayerState,
    sweep: Sweep,
}

impl Rig {
    fn at(feet: DVec3, yaw: f32) -> Self {
        let mut player = PlayerState::new(feet);
        player.input.yaw = yaw;
        Self {
            config: config(),
            transform: Transform {
                position: feet,
                yaw: 0.0,
            },
            player,
            sweep: Sweep::default(),
        }
    }

    fn set(&mut self, f: impl FnOnce(&mut PlayerInput)) {
        f(&mut self.player.input);
    }

    fn step(&mut self, w: &mut World, n: u32) {
        let mut pushes = Vec::new();
        for _ in 0..n {
            pushes.clear();
            Walker.step(&mut Control {
                world: w,
                pushes: &mut pushes,
                transform: &mut self.transform,
                player: &mut self.player,
                config: &self.config,
                serial: 0,
                sweep: &mut self.sweep,
            });
            for p in &pushes {
                w.apply_push(p, glam::Vec3::new(0.0, -9.81, 0.0));
            }
        }
    }

    fn feet(&self) -> Vec3 {
        self.transform.position.as_vec3()
    }
}

fn input(forward: i8) -> impl FnOnce(&mut PlayerInput) {
    move |i| {
        i.forward = forward;
        i.up = false;
        i.sprint = false;
    }
}

/// Flat stone floor at y = 0 with a 0.25 m step at x >= 2 and a wall at
/// x >= 6.
fn world() -> World {
    let mut w = lithium_core::testutil::world(WorldConfig::from_levels(vec![LevelConfig {
        dims: UVec3::new(8, 4, 8),
        max_trace_distance: f32::INFINITY,
    }]));
    let coords: Vec<IVec3> = w.levels[0].window_coords().collect();
    for c in coords {
        let p = if c.y < 0 {
            PackedChunk::uniform(STONE)
        } else {
            PackedChunk::empty()
        };
        w.insert_packed(0, c, &p).unwrap();
    }
    for z in -32..32 {
        for x in 32..96 {
            for y in 0..4 {
                w.set_voxel(0, IVec3::new(x, y, z), STONE).unwrap();
            }
        }
        for x in 96..100 {
            for y in 0..64 {
                w.set_voxel(0, IVec3::new(x, y, z), STONE).unwrap();
            }
        }
    }
    w
}

/// The command payload round-trips (quantised) and refuses junk.
#[test]
fn input_codec() {
    let i = PlayerInput {
        forward: 1,
        right: -1,
        up: true,
        down: false,
        sprint: true,
        mode: MoveMode::Fly,
        yaw: 4.0,
        pitch: -0.7,
        steering: crate::glider::Steering::Stick,
        stick: [-127, 64],
    };
    let (serial, d) = PlayerInput::decode(&i.encode(1 << 40 | 3)).unwrap();
    assert_eq!(serial, 1 << 40 | 3);
    assert_eq!(d, i.quantised());
    assert!((d.yaw - 4.0).abs() < 1e-4 && (d.pitch + 0.7).abs() < 1e-4);
    assert_eq!(PlayerInput::decode(&d.encode(7)).unwrap().1, d, "stable");
    let b = i.encode(5);
    for n in 0..b.len() {
        assert!(PlayerInput::decode(&b[..n]).is_none());
    }
    let mut bad = b.clone();
    bad[9] = 2;
    assert!(PlayerInput::decode(&bad).is_none());
    bad = b.clone();
    bad[8] = 0x40;
    assert!(PlayerInput::decode(&bad).is_none());
    bad = b.clone();
    bad[8] = 0x30;
    assert!(PlayerInput::decode(&bad).is_none(), "steering 3");
    bad = b.clone();
    bad[16] = 0x80;
    assert!(PlayerInput::decode(&bad).is_none(), "stick -128");
}

#[test]
fn falls_lands_steps_up_and_stops_at_walls() {
    let mut w = world();
    // Facing +x (yaw -90 degrees), 3 m above the floor.
    let mut r = Rig::at(DVec3::new(0.0, 3.0, 0.0), -90f32.to_radians());
    r.step(&mut w, 2 * STEPS);
    assert!(r.player.on_ground);
    assert!(r.feet().y.abs() < 1e-3, "landed: {}", r.feet());
    // Walk forward: up the 4-voxel step, then stopped by the wall.
    r.set(input(1));
    r.step(&mut w, 3 * STEPS);
    let f = r.feet();
    assert!((f.y - 0.25).abs() < 1e-3, "stepped up: {f}");
    assert!((f.x + WIDTH * 0.5 - 6.0).abs() < 1e-3, "at the wall: {f}");
    // Jump: rises, then lands again.
    r.set(|i| {
        i.forward = 0;
        i.up = true;
    });
    r.step(&mut w, 20);
    assert!(r.feet().y > 0.5);
    r.set(|i| i.up = false);
    r.step(&mut w, 2 * STEPS);
    assert!(r.player.on_ground);
}

/// At the fixed step: a sprint into a one-voxel wall stops at it.
#[test]
fn sprinting_never_passes_a_thin_wall() {
    let mut w = world();
    for z in -32..32 {
        for y in 0..32 {
            w.set_voxel(0, IVec3::new(-40, y, z), STONE).unwrap();
        }
    }
    let x = -2.4375 + WIDTH as f64 * 0.5 + 0.05;
    let mut r = Rig::at(DVec3::new(x, 0.01, 0.0), 90f32.to_radians());
    r.step(&mut w, 60);
    assert!(r.player.on_ground);
    r.set(|i| {
        i.forward = 1;
        i.sprint = true;
    });
    r.step(&mut w, 2 * STEPS);
    assert!(r.feet().x - WIDTH * 0.5 > -2.4375 - 1e-3, "{}", r.feet());
}

fn diagonal_slope(run: i32) -> World {
    let mut w = lithium_core::testutil::world(WorldConfig::from_levels(vec![LevelConfig {
        dims: UVec3::new(8, 4, 8),
        max_trace_distance: f32::INFINITY,
    }]));
    let coords: Vec<IVec3> = w.levels[0].window_coords().collect();
    for c in coords {
        let p = if c.y < 0 {
            PackedChunk::uniform(STONE)
        } else {
            PackedChunk::empty()
        };
        w.insert_packed(0, c, &p).unwrap();
    }
    for z in -256i32..256 {
        for x in -256i32..256 {
            let h = (x + z).div_euclid(run);
            for y in 0..h.min(60) {
                w.set_voxel(0, IVec3::new(x, y, z), STONE).unwrap();
            }
        }
    }
    w
}

/// Walking diagonally up and down a voxel slope never stalls, and going
/// down the feet never leave the ground.
#[test]
fn walking_diagonally_up_and_down_a_slope_never_stalls() {
    let speed = WalkerParams::default().speed_mps;
    for rise_every in [1, 2, 3, 4, 6] {
        let mut w = diagonal_slope(rise_every);
        let mut r = Rig::at(DVec3::new(-10.0, 0.5, -10.0), -135f32.to_radians());
        r.step(&mut w, STEPS);
        assert!(r.player.on_ground);
        for (yaw, up) in [(-135f32, true), (45.0, false)] {
            r.set(|i| {
                i.yaw = yaw.to_radians();
                i.forward = 1;
            });
            let mut last = r.feet();
            for k in 0..480 {
                r.step(&mut w, 1);
                let f = r.feet();
                let d = Vec2::new(f.x - last.x, f.z - last.z).length();
                assert!(
                    d >= 0.9 * speed / STEPS as f32,
                    "rise every {rise_every}, up {up}: stalled at {k}: {f}"
                );
                if up {
                    assert!(f.y >= last.y - 1e-4, "dropped at {k}");
                } else {
                    assert!(f.y <= last.y + 1e-4, "rose going down at {k}");
                    assert!(r.player.on_ground, "airborne going down at {k}");
                }
                last = f;
            }
        }
    }
}

/// [`world`] translated by `off` level 0 voxels (whole chunks).
fn world_at(off: IVec3) -> World {
    let mut w = lithium_core::testutil::world(WorldConfig::from_levels(vec![LevelConfig {
        dims: UVec3::new(8, 4, 8),
        max_trace_distance: f32::INFINITY,
    }]));
    let off_m = off.as_dvec3() / VOXELS_PER_METER as f64;
    w.recenter_all(off_m, &mut Vec::new());
    let coords: Vec<IVec3> = w.levels[0].window_coords().collect();
    for c in coords {
        let p = if c.y < off.y / 64 {
            PackedChunk::uniform(STONE)
        } else {
            PackedChunk::empty()
        };
        w.insert_packed(0, c, &p).unwrap();
    }
    let mut set =
        |x: i32, y: i32, z: i32| w.set_voxel(0, off + IVec3::new(x, y, z), STONE).unwrap();
    for z in -32..32 {
        for x in 32..96 {
            for y in 0..4 {
                set(x, y, z);
            }
        }
        for x in 96..100 {
            for y in 0..64 {
                set(x, y, z);
            }
        }
        for y in 0..32 {
            set(-40, y, z);
        }
    }
    w
}

/// Feet (relative to `off`) of a scripted walk in [`world_at`].
fn scripted_walk(off: IVec3) -> Vec<DVec3> {
    let mut w = world_at(off);
    let off_m = off.as_dvec3() / VOXELS_PER_METER as f64;
    let mut r = Rig::at(off_m + DVec3::new(0.0, 3.0, 0.0), -90f32.to_radians());
    let mut out = Vec::new();
    let mut go = |r: &mut Rig, w: &mut World, n: u32| {
        for _ in 0..n {
            r.step(w, 1);
            out.push(r.transform.position - off_m);
        }
    };
    go(&mut r, &mut w, 240);
    r.set(input(1));
    go(&mut r, &mut w, 360);
    r.set(|i| {
        i.yaw = 90f32.to_radians();
        i.sprint = true;
    });
    go(&mut r, &mut w, 480);
    r.set(|i| {
        i.forward = 0;
        i.sprint = false;
        i.up = true;
    });
    go(&mut r, &mut w, 120);
    out
}

/// The same walk 5 km, 100 km and 1,000 km from the origin follows the
/// same path as at the origin, to the bit.
#[test]
fn a_far_walk_equals_the_walk_at_the_origin() {
    let home = scripted_walk(IVec3::ZERO);
    let last = *home.last().unwrap();
    assert!(last.x - WIDTH as f64 * 0.5 > -2.4375 - 1e-3, "{last}");
    for km in [5, 100, 1000] {
        let off = IVec3::new(km * 16_000, 64, -km * 16_000);
        let far = scripted_walk(off);
        if let Some(i) = home.iter().zip(&far).position(|(a, b)| a != b) {
            panic!("{km} km: step {i}: origin {}, far {}", home[i], far[i]);
        }
    }
}

/// Over terrain that has not streamed in the player holds still.
#[test]
fn unloaded_terrain_below_holds_the_player_still() {
    let mut w = world();
    for x in -1..=0 {
        for z in -1..=0 {
            w.evict_chunk(0, IVec3::new(x, -1, z));
        }
    }
    let mut r = Rig::at(DVec3::new(0.0, 3.0, 0.0), 0.0);
    r.step(&mut w, 240);
    assert!(
        r.feet().y >= 0.0,
        "fell into unloaded terrain: {}",
        r.feet()
    );
}

#[test]
fn grass_blades_do_not_lift_the_player() {
    let mut w = world();
    for z in -8..8 {
        for x in -40..-8 {
            for y in 0..6 {
                w.set_voxel(0, IVec3::new(x, y, z), GRASS_BLADE).unwrap();
            }
        }
    }
    let mut r = Rig::at(DVec3::new(0.0, 0.01, 0.0), 90f32.to_radians());
    r.set(input(1));
    r.step(&mut w, STEPS);
    let f = r.feet();
    assert!(f.x < -1.0 && f.y.abs() < 1e-3, "{f}");
}

#[test]
fn start_inside_terrain_pushes_up() {
    let mut w = world();
    let mut r = Rig::at(DVec3::new(0.0, -0.5, 0.0), 0.0);
    r.step(&mut w, 1);
    assert!((0.0..0.1).contains(&r.feet().y), "{}", r.feet());
}

/// Walking into a crate pushes it (inside the step); without pushes a
/// column holds the player back; dropped onto it the player stands on it.
#[test]
fn walking_into_an_object_pushes_it_and_standing_on_one_holds() {
    let block = lithium_core::object::pack_dense(|v| {
        if v.cmplt(IVec3::new(6, 12, 6)).all() {
            STONE
        } else {
            0
        }
    });
    let at = DVec3::new(1.2, 0.36, 0.0);
    // A 0.75 m wooden cube (too tall to step onto, too wide to tip).
    let crate_ = lithium_core::object::pack_dense(|v| {
        if v.cmplt(IVec3::splat(12)).all() {
            WOOD
        } else {
            0
        }
    });
    let mut w = world();
    let id = w
        .add_object(
            &crate_,
            ObjectState::at(DVec3::new(1.4, 0.38, 0.0), IVec3::ZERO),
        )
        .unwrap();
    let mut session = Session::default();
    session.simulate(&mut w, 1.0);
    let rest = w.objects.get(id).unwrap().state.position;
    let mut r = Rig::at(DVec3::new(0.0, 0.01, 0.0), -90f32.to_radians());
    r.set(input(1));
    for _ in 0..180 {
        r.step(&mut w, 1);
        session.advance(&mut w, 1);
    }
    let moved = w.objects.get(id).unwrap().state.position;
    assert!(moved.x > rest.x + 0.2, "pushed: {rest} -> {moved}");

    let mut w2 = world();
    let id2 = w2
        .add_object(&block, ObjectState::at(at, IVec3::ZERO))
        .unwrap();
    let mut r = Rig::at(DVec3::new(0.0, 0.01, 0.0), -90f32.to_radians());
    r.config.walker.push_n = 0.0;
    r.set(input(1));
    r.step(&mut w2, STEPS);
    assert_eq!(w2.objects.get(id2).unwrap().state.position, at);
    let face = at.x as f32 - 3.0 / 16.0;
    assert!(
        (r.feet().x + WIDTH * 0.5 - face).abs() < 0.07,
        "{}",
        r.feet()
    );
    let mut r2 = Rig::at(DVec3::new(at.x, 1.4, at.z), 0.0);
    r2.config.walker.push_n = 0.0;
    r2.step(&mut w2, 180);
    assert!(r2.player.on_ground);
    let f = r2.feet().y;
    assert!(f > 0.65 && f < 0.8, "on the column: {f}");
}

/// Flight moves along the look at the flying speed, through walls, and
/// switching back to walking puts the body down where it is.
#[test]
fn flies_through_everything_and_lands_on_switching_back() {
    let mut w = world();
    let mut r = Rig::at(DVec3::new(0.0, 0.01, 0.0), -90f32.to_radians());
    r.step(&mut w, 10);
    r.set(|i| {
        i.mode = MoveMode::Fly;
        i.forward = 1;
        i.pitch = 0.0;
    });
    r.step(&mut w, STEPS);
    let p = WalkerParams::default();
    assert!((r.feet().x - p.fly_mps).abs() < 1e-3, "{}", r.feet());
    assert!(r.player.body.is_none());
    // Through the wall at x 6..6.25, then up.
    r.step(&mut w, STEPS);
    assert!(r.feet().x > 11.9, "{}", r.feet());
    r.set(|i| {
        i.forward = 0;
        i.up = true;
    });
    let y = r.feet().y;
    r.step(&mut w, STEPS / 2);
    assert!((r.feet().y - (y + p.fly_mps / 2.0)).abs() < 1e-3);
    r.set(|i| {
        i.up = false;
        i.mode = MoveMode::Walk;
    });
    r.step(&mut w, 3 * STEPS);
    assert!(
        r.player.on_ground && r.feet().y.abs() < 1e-3,
        "{}",
        r.feet()
    );
}

/// In a pool the player sinks slowly, rises with Space and dives with
/// Ctrl, and swims at the swimming speed.
#[test]
fn swims_rises_and_dives() {
    let mut w = world();
    for z in -96..96 {
        for x in -96..96 {
            for y in -64..0 {
                w.set_voxel(0, IVec3::new(x, y, z), WATER).unwrap();
            }
        }
    }
    let mut r = Rig::at(DVec3::new(0.0, -1.2, 0.0), 0.0);
    r.step(&mut w, 10);
    assert!(r.player.in_liquid);
    let y0 = r.feet().y;
    r.step(&mut w, STEPS);
    let sunk = y0 - r.feet().y;
    let p = WalkerParams::default();
    assert!(sunk > 0.0 && sunk < p.sink_mps * 1.1, "sank {sunk}");
    r.set(|i| i.down = true);
    let y1 = r.feet().y;
    r.step(&mut w, STEPS / 2);
    assert!(y1 - r.feet().y > 0.5, "dove {}", y1 - r.feet().y);
    r.set(|i| {
        i.down = false;
        i.up = true;
    });
    let y2 = r.feet().y;
    r.step(&mut w, STEPS);
    assert!(r.feet().y - y2 > 0.8, "rose {}", r.feet().y - y2);
    // Under the surface (sinking slowly) it swims at the swimming speed.
    r.set(|i| {
        i.up = false;
        i.down = true;
    });
    r.step(&mut w, STEPS / 4);
    r.set(|i| {
        i.down = false;
        i.forward = 1;
    });
    let x0 = r.feet().z;
    r.step(&mut w, STEPS);
    let swum = (r.feet().z - x0).abs();
    assert!((swum - p.swim_mps).abs() < 0.05, "swam {swum}");
}

/// A plank balanced on a ridge tips under a player standing on one end:
/// the player's weight goes into the object it stands on, inside the
/// step. Without weight it stays level.
#[test]
fn a_plank_tips_under_the_players_weight() {
    let run = |mass_kg: f32| {
        let mut w = world();
        w.wind =
            lithium_core::wind::WindField::new(lithium_core::wind::WindSettings::default().calm());
        // A stone ridge 0.25 m wide and high along z.
        for z in -16..16 {
            for y in 0..4 {
                for x in -18..-14 {
                    w.set_voxel(0, IVec3::new(x, y, z), STONE).unwrap();
                }
            }
        }
        // A 2 m by 1 m wooden plank, 2 voxels thick, centred on it.
        let plank = lithium_core::object::pack_dense(|v| {
            if v.cmplt(IVec3::new(32, 2, 16)).all() {
                WOOD
            } else {
                0
            }
        });
        let centre = DVec3::new(-1.0, 4.0 / 16.0 + 1.5 / 16.0, 0.0);
        let id = w
            .add_object(&plank, ObjectState::at(centre, IVec3::ZERO))
            .unwrap();
        let mut session = Session::default();
        session.simulate(&mut w, 1.0);
        let level = w.objects.get(id).unwrap().state.rotation;
        let mut r = Rig::at(centre + DVec3::new(0.75, 0.2, 0.0), 0.0);
        r.config.walker.mass_kg = mass_kg;
        r.set(input(0));
        for _ in 0..2 * STEPS {
            r.step(&mut w, 1);
            session.advance(&mut w, 1);
        }
        let o = w.objects.get(id).unwrap();
        let tipped = level.angle_between(o.state.rotation);
        assert!(o.state.position.y > 0.2, "the plank rests on the ridge");
        (tipped, r.player.on_ground)
    };
    let (tipped, stood) = run(75.0);
    assert!(stood, "it stands on the plank");
    assert!(tipped > 0.1, "the plank tips under 75 kg: {tipped} rad");
    let (still, _) = run(0.0);
    assert!(
        still < 0.01,
        "weightless, the plank stays level: {still} rad"
    );
}
