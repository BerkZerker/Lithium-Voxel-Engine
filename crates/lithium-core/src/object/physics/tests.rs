//! Warm starting and object-object contacts.

use glam::{DVec3, IVec3, Quat, UVec3, Vec3};

use super::{ObjectPhysics, PhysicsSettings};
use crate::config::{LevelConfig, WorldConfig};
use crate::object::{ObjectId, ObjectState, pack_dense};
use crate::testutil::mat::STONE;
use crate::{PackedChunk, World};

mod waves;

/// One level of 4^3 chunks (-8..8 m), stone below y = 0.
pub(super) fn flat_world() -> World {
    let mut w = crate::testutil::world(WorldConfig::from_levels(vec![LevelConfig {
        dims: UVec3::splat(4),
        max_trace_distance: f32::INFINITY,
    }]));
    // Contact tests run in calm air: wind drag (the force hook) would
    // add its own push to the solver's numbers.
    w.wind = crate::wind::WindField::new(crate::wind::WindSettings::default().calm());
    let coords: Vec<IVec3> = w.levels[0].window_coords().collect();
    for c in coords {
        let p = if c.y < 0 {
            PackedChunk::uniform(STONE)
        } else {
            PackedChunk::empty()
        };
        w.insert_packed(0, c, &p).unwrap();
    }
    w
}

/// A solid cube of `edge` voxels in the corner of the object grid.
pub(super) fn cube(edge: i32) -> PackedChunk {
    pack_dense(|v| {
        if v.cmplt(IVec3::splat(edge)).all() {
            STONE
        } else {
            0
        }
    })
}

/// Settings that never sleep or stamp, so motion can be watched.
fn awake(warm_start: f32) -> PhysicsSettings {
    PhysicsSettings {
        warm_start,
        sleep_after: None,
        stamp_after: None,
        ..Default::default()
    }
}

pub(super) fn run(w: &mut World, p: &mut ObjectPhysics, steps: u32) {
    for _ in 0..steps {
        p.step(w);
        w.clock.advance();
    }
}

/// RMS distance from the mean position (mm), RMS speed (mm/s) and RMS
/// angular speed (mrad/s) of a track of states.
fn jitter(track: &[ObjectState]) -> (f64, f64, f64) {
    let n = track.len() as f64;
    let mean = track.iter().map(|s| s.position).sum::<DVec3>() / n;
    let rms = |f: &dyn Fn(&ObjectState) -> f64| (track.iter().map(f).sum::<f64>() / n).sqrt();
    (
        rms(&|s| s.position.distance_squared(mean)) * 1e3,
        rms(&|s| s.velocity.length_squared() as f64) * 1e3,
        rms(&|s| s.angular_velocity.length_squared() as f64) * 1e3,
    )
}

/// Jitter of a resting box: RMS distance from its mean position (mm),
/// RMS speed (mm/s) and RMS angular speed (mrad/s) over `steps` steps
/// after 240 steps of settling.
fn resting_box_jitter(warm_start: f32, yaw_deg: f32, steps: u32) -> (f64, f64, f64) {
    let mut w = flat_world();
    let mut state = ObjectState::at(DVec3::new(0.5, 0.26, 0.5), IVec3::ZERO);
    state.rotation = Quat::from_rotation_y(yaw_deg.to_radians());
    let id = w.add_object(&cube(8), state).unwrap();
    let mut p = ObjectPhysics::new(awake(warm_start));
    run(&mut w, &mut p, 240);
    let mut track = Vec::with_capacity(steps as usize);
    for _ in 0..steps {
        run(&mut w, &mut p, 1);
        let s = w.objects.get(id).unwrap().state;
        track.push(s);
    }
    jitter(&track)
}

/// Jitter of the top box of a stack of `n` boxes (as
/// [`resting_box_jitter`]), and the top box's drift from its start (mm).
fn stack_jitter(warm_start: f32, n: usize, steps: u32) -> (f64, f64, f64, f64) {
    let mut w = flat_world();
    let mut ids = Vec::new();
    for k in 0..n {
        let y = 0.26 + 0.51 * k as f64;
        let state = ObjectState::at(DVec3::new(0.5, y, 0.5), IVec3::ZERO);
        ids.push(w.add_object(&cube(8), state).unwrap());
    }
    let top = *ids.last().unwrap();
    let start = w.objects.get(top).unwrap().state.position;
    let mut p = ObjectPhysics::new(awake(warm_start));
    run(&mut w, &mut p, 240);
    let mut track = Vec::with_capacity(steps as usize);
    for _ in 0..steps {
        run(&mut w, &mut p, 1);
        track.push(w.objects.get(top).unwrap().state);
    }
    let (pos, vel, ang) = jitter(&track);
    let drift = track.last().unwrap().position.distance(start);
    (pos, vel, ang, drift * 1e3)
}

/// Warm starting cuts the jitter of a box resting on flat ground and of
/// the top box of a stack (sleep off, 1000 steps). Run with `--nocapture`
/// to print the comparison table.
#[test]
fn warm_starting_reduces_resting_jitter() {
    let warm = super::DEFAULT_WARM_START;
    for yaw in [0.0, 30.0] {
        let cold = resting_box_jitter(0.0, yaw, 1000);
        let half = resting_box_jitter(0.5, yaw, 1000);
        let on = resting_box_jitter(warm, yaw, 1000);
        println!(
            "box, yaw {yaw}: cold {cold:.4?} half {half:.4?} warm {on:.4?} (mm, mm/s, mrad/s)"
        );
        assert!(on.1 < cold.1 * 0.5, "warm {on:?} cold {cold:?}");
    }
    for n in [2, 3] {
        let cold = stack_jitter(0.0, n, 1000);
        let half = stack_jitter(0.5, n, 1000);
        let on = stack_jitter(warm, n, 1000);
        println!(
            "stack of {n}: cold {cold:.4?} half {half:.4?} warm {on:.4?} (mm, mm/s, mrad/s, drift mm)"
        );
        assert!(on.1 < cold.1 * 0.1, "warm {on:?} cold {cold:?}");
    }
}

/// Contacts are cached by stable key and found again next step; a
/// sleeping object's contacts leave the cache.
#[test]
fn resting_contacts_are_cached_until_sleep() {
    let mut w = flat_world();
    w.add_object(
        &cube(8),
        ObjectState::at(DVec3::new(0.5, 0.26, 0.5), IVec3::ZERO),
    )
    .unwrap();
    let mut p = ObjectPhysics::new(awake(1.0));
    run(&mut w, &mut p, 120);
    // The bottom face's 64 samples rest on the ground, reduced to the
    // patch's four corners (`reduce.rs`).
    let n = w.contact_warm.len();
    assert_eq!(n, 4, "the bottom face rests on its corners");
    p.settings.sleep_after = Some(1);
    run(&mut w, &mut p, 2);
    assert_eq!(w.contact_warm.len(), 0);
}

pub(super) fn ball(r: f32) -> PackedChunk {
    crate::object::solid_sphere(r, STONE)
}

/// Two balls thrown at each other bounce off instead of passing through.
#[test]
fn objects_collide_with_each_other() {
    let mut w = flat_world();
    let mut a = ObjectState::at(DVec3::new(-1.0, 1.2, 0.5), IVec3::ZERO);
    a.velocity = Vec3::X * 4.0;
    let mut b = ObjectState::at(DVec3::new(1.0, 1.2, 0.5), IVec3::ZERO);
    b.velocity = Vec3::NEG_X * 4.0;
    let ia = w.add_object(&ball(0.3), a).unwrap();
    let ib = w.add_object(&ball(0.3), b).unwrap();
    let mut p = ObjectPhysics::new(PhysicsSettings::default());
    run(&mut w, &mut p, 120);
    let (pa, pb) = (
        w.objects.get(ia).unwrap().state.position,
        w.objects.get(ib).unwrap().state.position,
    );
    assert!(pb.x - pa.x > 0.55, "they did not pass through: {pa} {pb}");
    assert!(pa.x < -0.25 && pb.x > 0.25, "they bounced apart: {pa} {pb}");
}

/// Pair contacts follow serials, not slots: the same objects in swapped
/// slots end bit-identical.
#[test]
fn pair_contacts_do_not_depend_on_slots() {
    let run_with = |order: [u64; 2]| {
        let mut w = flat_world();
        let make = |serial: u64| {
            let mut s = ObjectState::at(
                DVec3::new(0.5 + 0.05 * serial as f64, 0.26 + 0.7 * serial as f64, 0.5),
                IVec3::ZERO,
            );
            s.angular_velocity = Vec3::new(0.0, 0.5, 0.0) * serial as f32;
            s
        };
        for serial in order {
            w.add_object_with_serial(&cube(8), make(serial), serial)
                .unwrap();
        }
        let mut p = ObjectPhysics::new(PhysicsSettings::default());
        run(&mut w, &mut p, 300);
        let mut states: Vec<_> = w
            .objects
            .iter()
            .map(|(_, o)| (o.serial, o.state, o.sleeping))
            .collect();
        states.sort_by_key(|s| s.0);
        states
    };
    let a = run_with([0, 1]);
    let b = run_with([1, 0]);
    assert_eq!(a, b);
    // The upper box landed on the lower one.
    assert!(a[1].1.position.y > 0.6, "{a:?}");
}

/// A sleeping stack wakes when a thrown ball hits it, and a box whose
/// support is removed wakes and falls.
#[test]
fn sleeping_objects_wake_when_hit_or_unsupported() {
    let mut w = flat_world();
    let lower = w
        .add_object(
            &cube(8),
            ObjectState::at(DVec3::new(0.5, 0.26, 0.5), IVec3::ZERO),
        )
        .unwrap();
    let upper = w
        .add_object(
            &cube(8),
            ObjectState::at(DVec3::new(0.5, 0.77, 0.5), IVec3::ZERO),
        )
        .unwrap();
    let mut p = ObjectPhysics::new(PhysicsSettings {
        stamp_after: None,
        ..Default::default()
    });
    run(&mut w, &mut p, 240);
    assert!(w.objects.get(upper).unwrap().sleeping);
    // Take the lower box away: within a support check the upper wakes.
    let rest = w.objects.get(upper).unwrap().state.position;
    w.remove_object(lower).unwrap();
    run(&mut w, &mut p, 120);
    let o = w.objects.get(upper).unwrap();
    assert!(
        o.state.position.y < rest.y - 0.3,
        "fell: {}",
        o.state.position
    );
    run(&mut w, &mut p, 240);
    assert!(w.objects.get(upper).unwrap().sleeping);
    // A ball thrown at it knocks it awake and moves it.
    let before = w.objects.get(upper).unwrap().state.position;
    let mut s = ObjectState::at(before + DVec3::new(-1.0, 0.1, 0.0), IVec3::ZERO);
    s.velocity = Vec3::new(6.0, 0.5, 0.0);
    w.add_object(&ball(0.2), s).unwrap();
    run(&mut w, &mut p, 30);
    let o = w.objects.get(upper).unwrap();
    assert!(!o.sleeping || o.state.position.x > before.x + 0.01);
    run(&mut w, &mut p, 60);
    let after = w.objects.get(upper).unwrap().state.position;
    assert!(after.x > before.x + 0.02, "pushed: {before} -> {after}");
    let _ = ObjectId(0);
}

/// A stack of three boxes stands, settles and sleeps, each box resting on
/// the one below.
#[test]
fn a_stack_of_boxes_stands_and_sleeps() {
    let mut w = flat_world();
    let mut ids = Vec::new();
    for k in 0..3 {
        let y = 0.26 + 0.51 * k as f64;
        let state = ObjectState::at(DVec3::new(0.5, y, 0.5), IVec3::ZERO);
        ids.push(w.add_object(&cube(8), state).unwrap());
    }
    let mut p = ObjectPhysics::new(PhysicsSettings {
        stamp_after: None,
        ..Default::default()
    });
    run(&mut w, &mut p, 360);
    // Top of what each box rests on: the ground, then the box below.
    let mut below = 0.0;
    for (k, id) in ids.iter().enumerate() {
        let o = w.objects.get(*id).unwrap();
        let s = o.state.position;
        println!("box {k}: {s:.4} asleep {}", o.sleeping);
        assert!(o.sleeping, "box {k} asleep");
        assert!(
            (s.x - 0.5).abs() < 0.01 && (s.z - 0.5).abs() < 0.01,
            "box {k} stays put: {s}"
        );
        // Surface samples are voxel centres, so a box sinks about half a
        // voxel into what it rests on; never more than 1.5 voxels.
        let bottom = s.y - 0.25;
        assert!(
            bottom > below - 1.5 / 16.0 && bottom < below + 0.1 / 16.0,
            "box {k} rests on what is below: bottom {bottom}, below {below}"
        );
        below = s.y + 0.25;
    }
}

/// `n` levels of 4^3 chunks (level 0: -8..8 m), stone below y = 0, every
/// window filled.
fn levels_world(n: usize) -> World {
    let mut w = crate::testutil::world(WorldConfig::from_levels(
        (0..n)
            .map(|i| LevelConfig {
                dims: UVec3::splat(4),
                max_trace_distance: if i + 1 == n {
                    f32::INFINITY
                } else {
                    8.0 * (1 << i) as f32
                },
            })
            .collect(),
    ));
    fill(&mut w);
    w
}

fn fill(w: &mut World) {
    for li in 0..w.levels.len() {
        let coords: Vec<IVec3> = w.levels[li].window_coords().collect();
        for c in coords {
            if w.chunk_ref(li, c) == crate::ChunkRef::UNLOADED {
                let p = if c.y < 0 {
                    PackedChunk::uniform(STONE)
                } else {
                    PackedChunk::empty()
                };
                w.insert_packed(li, c, &p).unwrap();
            }
        }
    }
}

/// 150 small sleeping balls on a grid around `x` (outside the level 0
/// window), parked by one step. Returns their serials and states. Each
/// rests on the ground (its lowest sample, 0.031 m under its centre, is
/// within a voxel of y = 0), so a support check keeps it asleep.
fn park_batch(w: &mut World, p: &mut ObjectPhysics, x: f64) -> Vec<(u64, ObjectState)> {
    let mut made = Vec::new();
    for i in 0..150 {
        let at = DVec3::new(
            x + (i % 10) as f64 * 0.3,
            0.07,
            -2.0 + (i / 10) as f64 * 0.3,
        );
        let id = w
            .add_object(&ball(0.1), ObjectState::at(at, IVec3::ZERO))
            .unwrap();
        let o = w.objects.get_mut(id).unwrap();
        o.sleeping = true;
        o.rest_steps = 7;
        made.push((o.serial, o.state));
    }
    run(w, p, 1);
    made
}

/// 300 objects frozen far away no longer hold slots, a cut near the
/// camera succeeds, and returning restores them as they were; parking
/// changes neither the state hash nor saves.
#[test]
fn far_frozen_objects_release_their_slots() {
    let mut w = levels_world(2);
    let mut p = ObjectPhysics::new(PhysicsSettings::default());
    let east = park_batch(&mut w, &mut p, 11.0);
    let west = park_batch(&mut w, &mut p, -14.0);
    assert_eq!(w.objects.len(), 0);
    assert_eq!(w.far_objects.len(), 300);
    let hash = w.state_hash();
    // A cut near the camera succeeds (300 > MAX_OBJECTS objects exist).
    let cut = crate::Edit::Sphere {
        center: glam::DVec3::new(0.5, -0.5, 0.5),
        radius: 0.5,
        material: 0,
    };
    let id = w.cut_to_object(&cut).unwrap().expect("cut");
    assert!(w.objects.get(id).is_some());
    w.remove_object(id);
    assert_ne!(w.state_hash(), hash, "the cut changed the world");
    // Parked objects are saved, and loading parks what does not fit.
    let path = std::env::temp_dir().join(format!("lithium_far_{}.lsav", std::process::id()));
    let meta = crate::SaveMeta {
        seed: 1,
        camera_position: DVec3::ZERO,
        yaw: 0.0,
        pitch: 0.0,
    };
    w.save(&path, &meta).unwrap();
    let mut loaded = levels_world(2);
    loaded.load_edits(&path).unwrap();
    std::fs::remove_file(&path).ok();
    assert_eq!(
        loaded.objects.len() + loaded.far_objects.len(),
        300,
        "every object survives a save"
    );
    // Back east: those 150 return exactly as they were; the west stay parked.
    let mut d = Vec::new();
    w.recenter_all(glam::DVec3::new(12.0, 0.0, 0.0), &mut d);
    fill(&mut w);
    // Restoring is storage, not state: the hash does not change.
    let parked_hash = w.state_hash();
    let mut restored = w.clone();
    restored.restore_far_objects();
    assert_eq!(restored.objects.len(), 150);
    assert_eq!(restored.state_hash(), parked_hash);
    run(&mut w, &mut p, 1);
    assert_eq!(w.objects.len(), 150);
    assert_eq!(w.far_objects.len(), 150);
    for (serial, state) in &east {
        let id = w.objects.find(*serial).expect("restored");
        let o = w.objects.get(id).unwrap();
        assert_eq!((o.state, o.sleeping), (*state, true));
        assert!(o.rest_steps >= 7, "kept its rest steps");
    }
    assert!(west.iter().all(|(s, _)| w.far_objects.contains(*s)));
    // Commands find parked objects by serial: a stamp is refused as
    // unloaded (they are beyond level 0), a spawn may not reuse the
    // serial, a despawn deletes it.
    use crate::command::{
        CommandError, CommandKind, FixedPose, FixedState, SpawnCommand, SpawnShape,
    };
    let (serial, state) = west[0];
    let pose = FixedPose::new(state.position, state.rotation);
    assert_eq!(
        w.issue(CommandKind::Stamp { serial, pose }),
        Err(CommandError::Unloaded)
    );
    let spawn = SpawnCommand {
        serial,
        shape: SpawnShape::Ball {
            radius: 400,
            material: STONE,
        },
        state: FixedState::from_state(&state),
    };
    assert_eq!(
        w.issue(CommandKind::Spawn(spawn)),
        Err(CommandError::SerialInUse(serial))
    );
    w.issue(CommandKind::Despawn { serial }).unwrap();
    assert!(!w.has_object(serial));
    assert!(w.delete_object(west[1].0));
    assert_eq!(w.far_objects.len(), 148);
}

/// The force hook: a game's force moves an awake object by `F/m dt` per
/// step, a torque turns it, and wind drag pushes a thrown cube
/// downwind; no forces at all leave the old motion.
#[test]
fn external_forces_push_awake_objects() {
    use std::sync::Arc;

    use super::forces::{ExternalForces, Forces, Wrench};
    use crate::object::VoxelObject;
    use crate::wind::{WindField, WindSettings};

    struct Push(Vec3, Vec3);
    impl ExternalForces for Push {
        fn name(&self) -> &str {
            "push"
        }
        fn wrench(&self, _: &World, _: &VoxelObject) -> Wrench {
            Wrench {
                force: self.0,
                torque: self.1,
            }
        }
    }

    let gravity_free = PhysicsSettings {
        gravity: Vec3::ZERO,
        ..awake(1.0)
    };
    let mut w = flat_world();
    w.wind = WindField::new(WindSettings::default().calm());
    let id = w
        .add_object(
            &cube(8),
            ObjectState::at(DVec3::new(0.5, 4.0, 0.5), IVec3::ZERO),
        )
        .unwrap();
    let mass = w.objects.get(id).unwrap().mass;
    let mut p = ObjectPhysics::new(gravity_free);
    p.forces = Forces::none();
    p.forces
        .push(Arc::new(Push(Vec3::new(mass, 0.0, 0.0), Vec3::Y)));
    run(&mut w, &mut p, 120);
    let o = w.objects.get(id).unwrap();
    // One second at 1 m/s^2 (less the linear damping).
    assert!(
        (o.state.velocity.x - 1.0).abs() < 0.06,
        "{:?}",
        o.state.velocity
    );
    assert!(o.state.angular_velocity.y > 0.0);
    assert_eq!(p.forces.remove("push"), 1);

    // Wind drag (the default force) pushes a cube downwind.
    let mut w = flat_world();
    w.wind = WindField::new(WindSettings {
        speed: 10.0,
        gust: 0.0,
        turbulence: 0.0,
        ..WindSettings::default()
    });
    let id = w
        .add_object(
            &cube(8),
            ObjectState::at(DVec3::new(0.5, 4.0, 0.5), IVec3::ZERO),
        )
        .unwrap();
    let mut p = ObjectPhysics::new(gravity_free);
    run(&mut w, &mut p, 60);
    let v = w.objects.get(id).unwrap().state.velocity;
    let dir = w.wind.settings.direction();
    let along = v.x * dir.x + v.z * dir.y;
    assert!(along > 0.01, "downwind {v:?} dir {dir:?}");
}

/// Buoyancy (water-math §16): a wood cube floats about 60 % submerged
/// (density 600 against water's 1000), a stone cube sinks to the bed.
#[test]
fn wood_floats_and_stone_sinks() {
    use crate::testutil::mat::{WATER, WOOD};
    let mut w = flat_world();
    // Water from the floor (y = 0) to y = 4 m.
    let coords: Vec<IVec3> = w.levels[0].window_coords().collect();
    for c in coords {
        if c.y == 0 {
            w.insert_packed(0, c, &PackedChunk::uniform(WATER)).unwrap();
        }
    }
    let block = |m: u8| pack_dense(|v| if v.cmplt(IVec3::splat(8)).all() { m } else { 0 });
    let wood = w
        .add_object(
            &block(WOOD),
            ObjectState::at(DVec3::new(0.5, 4.6, 0.5), IVec3::ZERO),
        )
        .unwrap();
    let stone = w
        .add_object(
            &block(STONE),
            ObjectState::at(DVec3::new(2.5, 3.0, 0.5), IVec3::ZERO),
        )
        .unwrap();
    let mut p = ObjectPhysics::new(awake(1.0));
    run(&mut w, &mut p, 1800);
    let o = w.objects.get(wood).unwrap();
    // The cube is 0.5 m: its bottom at y - 0.25.
    let submerged = (4.0 - (o.state.position.y - 0.25)) / 0.5;
    assert!(
        (submerged - 0.6).abs() < 0.08,
        "wood {submerged} submerged at {:?}, v {:?}",
        o.state.position,
        o.state.velocity
    );
    assert!(
        o.state.velocity.length() < 0.05,
        "still bobbing: {:?}",
        o.state.velocity
    );
    let s = w.objects.get(stone).unwrap();
    assert!(s.state.position.y < 0.3, "stone at {:?}", s.state.position);
}

/// A current: the world's flow sampler moves the water, and a floating
/// wood cube drifts with it (drag is relative to the flow).
#[test]
fn floating_wood_drifts_with_the_current() {
    use crate::flow::FlowSampler;
    use crate::testutil::mat::{WATER, WOOD};
    #[derive(Debug)]
    struct Current;
    impl FlowSampler for Current {
        fn name(&self) -> &str {
            "current"
        }
        fn velocity(&self, _: &World, _: DVec3) -> Option<Vec3> {
            Some(Vec3::new(0.0, 0.0, 0.5))
        }
    }
    let mut w = flat_world();
    let coords: Vec<IVec3> = w.levels[0].window_coords().collect();
    for c in coords {
        if c.y == 0 {
            w.insert_packed(0, c, &PackedChunk::uniform(WATER)).unwrap();
        }
    }
    w.flow = std::sync::Arc::new(Current);
    let block = pack_dense(|v| {
        if v.cmplt(IVec3::splat(8)).all() {
            WOOD
        } else {
            0
        }
    });
    let wood = w
        .add_object(
            &block,
            ObjectState::at(DVec3::new(0.5, 3.9, 0.5), IVec3::ZERO),
        )
        .unwrap();
    let mut p = ObjectPhysics::new(awake(1.0));
    run(&mut w, &mut p, 600);
    let o = w.objects.get(wood).unwrap();
    assert!(
        o.state.velocity.z > 0.3 && o.state.position.z > 1.0,
        "drift {:?} at {:?}",
        o.state.velocity,
        o.state.position
    );
    assert!(o.state.velocity.x.abs() < 0.05, "{:?}", o.state.velocity);
}
