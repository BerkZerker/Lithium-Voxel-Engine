//! Command path tests: quantisation, refusal, logging, serials, undo as
//! a forward command.

use glam::{DVec3, IVec3, UVec3, Vec3};

use super::*;
use crate::config::{LevelConfig, WorldConfig};
use crate::edit::voxels_in_edit;
use crate::object::ObjectState;
use crate::testutil::mat::{DIRT, STONE};
use crate::{Edit, EditHistory, PackedChunk, Session};

/// One level of 4^3 chunks, stone below y = 0, all loaded.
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
        w.insert_packed(0, c, &p).unwrap();
    }
    w
}

fn all_voxels(w: &World) -> Vec<u8> {
    let mut v = Vec::new();
    for z in -40..40 {
        for y in -24..24 {
            for x in -40..40 {
                v.push(w.get_voxel(0, IVec3::new(x, y, z)));
            }
        }
    }
    v
}

/// A brush built from `f32` metres rounds to 1/4096 m; a brush already
/// on that grid survives the round trip exactly and touches the same
/// voxels.
#[test]
fn command_quantisation() {
    let e = Edit::Sphere {
        center: DVec3::new(0.3, -0.2, 0.1),
        radius: 1.3,
        material: STONE,
    };
    let f = FixedEdit::from_edit(&e);
    let FixedShape::Sphere { center, radius } = f.shape else {
        panic!("sphere");
    };
    assert_eq!(center, glam::I64Vec3::new(1229, -819, 410));
    assert_eq!(radius, 5325);
    // Idempotent: quantising the applied brush gives the same command.
    assert_eq!(FixedEdit::from_edit(&f.to_edit()), f);
    // On-grid values: identical voxel sets.
    let on_grid = Edit::Box {
        min: DVec3::new(-0.25, -1.0, 0.125),
        max: DVec3::new(1.5, 0.0625, 2.0),
        material: DIRT,
    };
    let q = FixedEdit::from_edit(&on_grid).to_edit();
    assert_eq!(q, on_grid);
    let cyl = Edit::Cylinder {
        center: DVec3::new(1.0, 0.5, -0.75),
        axis: Vec3::new(0.0, 1.0, 0.0),
        radius: 0.5,
        half_height: 1.0,
        material: DIRT,
    };
    let qc = FixedEdit::from_edit(&cyl).to_edit();
    assert_eq!(
        voxels_in_edit(&qc).collect::<Vec<_>>(),
        voxels_in_edit(&cyl).collect::<Vec<_>>()
    );
    // Poses: 1/4096 m and 2^-30 per quaternion component.
    let rot = glam::Quat::from_rotation_y(0.7);
    let p = FixedPose::new(DVec3::new(1.0, -2.5, 1000.125), rot);
    assert_eq!(p.position, glam::I64Vec3::new(4096, -10240, 4_096_512));
    assert!(p.rotation_quat().angle_between(rot) < 1e-6);
}

#[test]
fn commands_on_unloaded_terrain_are_refused_not_treated_as_air() {
    let mut w = world();
    w.evict_chunk(0, IVec3::new(0, -1, 0));
    let before = all_voxels(&w);
    let e = FixedEdit::from_edit(&Edit::Sphere {
        center: DVec3::new(1.0, -0.5, 1.0),
        radius: 1.0,
        material: 0,
    });
    assert_eq!(w.issue(CommandKind::Edit(e)), Err(CommandError::Unloaded));
    // Partly outside the window: refused too (not clipped).
    let edge = FixedEdit::from_edit(&Edit::Sphere {
        center: DVec3::new(7.9, -0.5, 1.0),
        radius: 1.0,
        material: 0,
    });
    assert_eq!(
        w.issue(CommandKind::Edit(edge)),
        Err(CommandError::Unloaded)
    );
    assert_eq!(all_voxels(&w), before);
    // Commands are due at the world's step only.
    let inside = FixedEdit::from_edit(&Edit::Sphere {
        center: DVec3::new(-4.0, -0.5, -4.0),
        radius: 1.0,
        material: 0,
    });
    assert_eq!(
        w.apply_command(&Command::local(CommandKind::Edit(inside)), 5),
        Err(CommandError::NotDue { tick: 5, step: 0 })
    );
    assert!(w.issue(CommandKind::Edit(inside)).is_ok());
}

#[test]
fn applied_commands_are_logged_while_recording() {
    let mut w = world();
    let e = CommandKind::Edit(FixedEdit::from_edit(&Edit::Sphere {
        center: DVec3::new(1.0, 0.0, 1.0),
        radius: 0.5,
        material: DIRT,
    }));
    w.issue(e.clone()).unwrap();
    assert!(w.log.is_empty(), "not recording by default");
    w.log.start();
    w.clock.step = 7;
    w.issue(e.clone()).unwrap();
    // Refused commands are not logged.
    let far = CommandKind::Edit(FixedEdit::from_edit(&Edit::Sphere {
        center: (Vec3::splat(100.0)).as_dvec3(),
        radius: 0.5,
        material: DIRT,
    }));
    assert!(w.issue(far).is_err());
    assert_eq!(w.log.entries, vec![(7, Command::local(e))]);
}

/// Commands past the world's edge are refused, not clamped, and are not
/// logged; the same command inside the edge applies.
#[test]
fn commands_past_the_world_edge_are_refused() {
    let mut w = world();
    let far = crate::consts::WORLD_LIMIT_M + 1.0;
    let spawn = |x: f64, serial: u64| {
        CommandKind::Spawn(SpawnCommand {
            serial,
            shape: SpawnShape::Ball {
                radius: 2048,
                material: STONE,
            },
            state: FixedState::from_state(&ObjectState::at(DVec3::new(x, 2.0, 0.0), IVec3::ZERO)),
        })
    };
    let s = w.allocate_object_serial();
    assert_eq!(w.issue(spawn(far, s)), Err(CommandError::OutsideWorld));
    assert_eq!(w.log.position, 0);
    assert!(w.issue(spawn(0.0, s)).is_ok());
}

#[test]
fn serials_are_assigned_by_the_authority_and_carried_by_commands() {
    let mut w = world();
    let s = w.allocate_object_serial();
    let spawn = SpawnCommand {
        serial: s + 10,
        shape: SpawnShape::Ball {
            radius: 2048,
            material: STONE,
        },
        state: FixedState::from_state(&ObjectState::at(DVec3::new(0.0, 2.0, 0.0), IVec3::ZERO)),
    };
    let CommandOutcome::Spawned(serial) = w.issue(CommandKind::Spawn(spawn.clone())).unwrap()
    else {
        panic!("spawned");
    };
    assert_eq!(serial, s + 10);
    assert_eq!(w.object(s + 10).unwrap().serial, s + 10);
    assert_eq!(
        w.issue(CommandKind::Spawn(spawn)),
        Err(CommandError::SerialInUse(s + 10))
    );
    // The counter moved past the carried serial.
    assert!(w.allocate_object_serial() > s + 10);
    assert_eq!(
        w.issue(CommandKind::Despawn { serial: s + 10 }),
        Ok(CommandOutcome::Despawned)
    );
    assert!(w.objects.is_empty());
    assert_eq!(
        w.issue(CommandKind::Stamp {
            serial: 999,
            pose: FixedPose::new(DVec3::ZERO, glam::Quat::IDENTITY)
        }),
        Err(CommandError::NoSuchObject(999))
    );
}

#[test]
fn a_cut_carries_its_serial_and_launch_velocity() {
    let mut w = world();
    let serial = w.allocate_object_serial();
    let mut cut = CutCommand::at_rest(
        FixedEdit::from_edit(&Edit::Sphere {
            center: DVec3::new(0.5, 0.0, 0.5),
            radius: 0.6,
            material: 0,
        }),
        serial,
    );
    cut.velocity = fixed::fixed_velocity(Vec3::new(0.0, 3.5, 1.0));
    let CommandOutcome::Cut(Some(s)) = w.issue(CommandKind::Cut(cut)).unwrap() else {
        panic!("cut");
    };
    let o = w.object(s).unwrap();
    assert_eq!(o.serial, serial);
    assert_eq!(o.state.velocity, Vec3::new(0.0, 3.5, 1.0));
    // A cut of air makes no object and changes nothing.
    let air = CutCommand::at_rest(
        FixedEdit::from_edit(&Edit::Sphere {
            center: DVec3::new(-4.0, 3.0, -4.0),
            radius: 0.5,
            material: 0,
        }),
        w.allocate_object_serial(),
    );
    assert_eq!(
        w.issue(CommandKind::Cut(air)),
        Ok(CommandOutcome::Cut(None))
    );
}

/// Undo and redo appear in the log as `Restore` and replay to the same
/// state.
#[test]
fn undo_is_a_command() {
    let mut w = world();
    w.log.start();
    let start = w.clone();
    let mut h = EditHistory::default();
    h.apply(
        &mut w,
        &Edit::Sphere {
            center: DVec3::new(1.0, -0.3, 1.0),
            radius: 1.2,
            material: 0,
        },
    )
    .unwrap();
    let cut = CutCommand::at_rest(
        FixedEdit::from_edit(&Edit::Sphere {
            center: DVec3::new(-2.0, 0.0, -2.0),
            radius: 0.8,
            material: 0,
        }),
        w.allocate_object_serial(),
    );
    h.cut(&mut w, &cut).unwrap().unwrap();
    assert!(h.undo(&mut w).unwrap());
    assert!(h.undo(&mut w).unwrap());
    assert!(h.redo(&mut w).unwrap());
    let kinds: Vec<&str> = w
        .log
        .entries
        .iter()
        .map(|(_, c)| match c.kind {
            CommandKind::Edit(_) => "edit",
            CommandKind::Cut(_) => "cut",
            CommandKind::Restore(_) => "restore",
            _ => "other",
        })
        .collect();
    assert_eq!(kinds, ["edit", "cut", "restore", "restore", "restore"]);
    // Replay the log into a copy of the starting world.
    let mut r = start;
    let mut session = Session::replay(Default::default(), w.log.take());
    session.apply_due(&mut r);
    assert_eq!(session.replay_errors, 0);
    assert_eq!(all_voxels(&r), all_voxels(&w));
    assert_eq!(r.objects.len(), w.objects.len());
}

#[test]
fn a_restore_needing_level0_terrain_is_refused_whole() {
    let mut w = world();
    let mut h = EditHistory::default();
    h.apply(
        &mut w,
        &Edit::Sphere {
            center: DVec3::new(0.0, 0.0, 0.0),
            radius: 0.5,
            material: 0,
        },
    )
    .unwrap();
    let edited = all_voxels(&w);
    let below = IVec3::new(0, -1, 0);
    w.evict_chunk(0, below);
    assert_eq!(h.undo(&mut w), Err(CommandError::Unloaded));
    assert!(w.restore_stored(0, below).is_some());
    assert_eq!(all_voxels(&w), edited);
    assert!(h.undo(&mut w).unwrap());
}

/// A recorded session (edits, a launched cut, a thrown ball that comes
/// to rest and is stamped by the authority, an undo) replays into a fresh
/// world with the same state hash at every step.
#[test]
fn record_replay_matches_every_step() {
    use crate::object::physics::PhysicsSettings;
    let settings = PhysicsSettings {
        stamp_after: Some(120),
        ..Default::default()
    };
    let mut w = world();
    w.log.start();
    let mut s = Session::new(settings);
    s.hash_steps = true;
    let mut h = EditHistory::default();
    for step in 0..720u64 {
        match step {
            3 => {
                h.apply(
                    &mut w,
                    &Edit::Sphere {
                        center: DVec3::new(2.0, -0.2, 2.0),
                        radius: 1.1,
                        material: 0,
                    },
                )
                .unwrap();
            }
            10 => {
                let mut cut = CutCommand::at_rest(
                    FixedEdit::from_edit(&Edit::Sphere {
                        center: DVec3::new(-2.0, 0.0, -1.0),
                        radius: 0.6,
                        material: 0,
                    }),
                    w.allocate_object_serial(),
                );
                cut.velocity = fixed::fixed_velocity(Vec3::new(0.5, 3.0, 0.2));
                cut.angular_velocity = fixed::fixed_velocity(Vec3::new(1.0, 0.0, -2.0));
                h.cut(&mut w, &cut).unwrap().unwrap();
            }
            20 => {
                let mut state = ObjectState::at(DVec3::new(0.0, 0.8, -3.0), IVec3::ZERO);
                state.velocity = Vec3::new(0.3, 0.5, 0.0);
                let serial = w.allocate_object_serial();
                w.issue(CommandKind::Spawn(SpawnCommand {
                    serial,
                    shape: SpawnShape::Ball {
                        radius: fixed::fixed_m(0.35),
                        material: DIRT,
                    },
                    state: FixedState::from_state(&state),
                }))
                .unwrap();
            }
            40 => {
                assert!(h.undo(&mut w).unwrap());
            }
            _ => {}
        }
        s.advance(&mut w, 1);
    }
    let stamps = w
        .log
        .entries
        .iter()
        .filter(|(_, c)| matches!(c.kind, CommandKind::Stamp { .. }))
        .count();
    assert!(
        stamps >= 1,
        "the ball comes to rest and is stamped: {:?}",
        w.objects
            .iter()
            .map(|(_, o)| (o.serial, o.sleeping, o.rest_steps, o.state.position))
            .collect::<Vec<_>>()
    );
    let end = w.state_hash();
    let recorded = std::mem::take(&mut s.step_hashes);

    let mut r = world();
    let mut rs = Session::replay(settings, w.log.take());
    rs.hash_steps = true;
    rs.advance(&mut r, 720);
    rs.apply_due(&mut r);
    assert_eq!(rs.replay_errors, 0);
    for (a, b) in recorded.iter().zip(&rs.step_hashes) {
        assert_eq!(a, b, "first divergence at step {}", a.0);
    }
    assert_eq!(recorded.len(), rs.step_hashes.len());
    assert_eq!(r.state_hash(), end);
    assert_eq!(all_voxels(&r), all_voxels(&w));
}

/// A game's command: a 1-voxel column of `material` `height` voxels tall
/// on top of voxel `at` (payload: voxel, height, material).
struct Pillar;

impl CommandHandler for Pillar {
    fn name(&self) -> &str {
        "test_pillar"
    }
    fn apply(&self, world: &mut World, payload: &[u8]) -> Result<u64, CommandError> {
        let mut r = PayloadReader::new(payload);
        let (at, height, material) = (r.ivec3()?, r.u32()?, r.u8()?);
        if height == 0 || height > 64 || !r.is_empty() {
            return Err(CommandError::Invalid("pillar payload"));
        }
        let edit = Edit::Box {
            min: (at + IVec3::Y).as_dvec3() / 16.0,
            max: (at + IVec3::new(1, 1 + height as i32, 1)).as_dvec3() / 16.0,
            material,
        };
        if !world.edit_region_loaded(&edit) {
            return Err(CommandError::Unloaded);
        }
        world.apply_edit_propagated(&edit)?;
        Ok(height as u64)
    }
}

fn pillar(world: &World, at: IVec3, height: u32) -> CommandKind {
    let payload = Payload::new().ivec3(at).u32(height).u8(DIRT).finish();
    world
        .commands
        .command("test_pillar", payload)
        .expect("registered")
}

/// Custom commands apply through the command path, are logged, refuse
/// whole, replay by name into a world that registered them under another
/// id, and registration closes at the first step.
#[test]
fn custom_commands_apply_log_and_replay_by_name() {
    let mut a = world();
    assert_eq!(a.commands.register(Pillar).unwrap(), 0);
    assert!(matches!(
        a.commands.register(Pillar),
        Err(CommandRegistryError::Duplicate(_))
    ));
    a.log.start();
    let at = IVec3::new(3, -1, 3);
    assert_eq!(a.issue(pillar(&a, at, 5)), Ok(CommandOutcome::Custom(5)));
    assert_eq!(a.get_voxel(0, at + IVec3::new(0, 5, 0)), DIRT);
    assert_eq!(a.get_voxel(0, at + IVec3::new(0, 6, 0)), 0);
    // Refused whole: a bad payload and an unregistered id change nothing.
    let before = all_voxels(&a);
    let bad = CommandKind::Custom(CustomCommand {
        kind: 0,
        payload: vec![1, 2],
    });
    assert!(matches!(a.issue(bad), Err(CommandError::Invalid(_))));
    let unknown = CommandKind::Custom(CustomCommand {
        kind: 7,
        payload: Vec::new(),
    });
    assert!(a.issue(unknown).is_err());
    assert_eq!(all_voxels(&a), before);
    assert_eq!(a.log.len(), 1);
    // A recording maps the id by name into a world with another order.
    let mut log = a.log.take();
    let mut b = world();
    struct Other;
    impl CommandHandler for Other {
        fn name(&self) -> &str {
            "test_other"
        }
        fn apply(&self, _: &mut World, _: &[u8]) -> Result<u64, CommandError> {
            Ok(0)
        }
    }
    b.commands.register(Other).unwrap();
    b.commands.register(Pillar).unwrap();
    b.commands
        .map_recorded(&a.commands.table(), &mut log)
        .unwrap();
    for (step, c) in &log {
        b.apply_command(c, *step).unwrap();
    }
    assert_eq!(all_voxels(&a), all_voxels(&b));
    assert_eq!(a.state_hash(), b.state_hash());
    // A recording naming a handler this world lacks is refused.
    assert!(
        world()
            .commands
            .map_recorded(&a.commands.table(), &mut log)
            .is_err()
    );
    // The first step closes registration.
    let mut session = Session::default();
    session.advance(&mut b, 1);
    assert!(b.registration_closed());
    assert!(matches!(
        b.commands.register(Other),
        Err(CommandRegistryError::Closed(_))
    ));
    assert!(matches!(
        b.materials.register(
            "late",
            crate::GpuMaterial::diffuse_srgb([1.0; 3]),
            Default::default()
        ),
        Err(crate::materials::PaletteError::Closed(_))
    ));
}

/// A session whose time of day is set, sped up, stopped and restarted by
/// commands replays into a fresh world with the same hour, sun direction
/// and state hash at every step; the hour follows the clock in between.
#[test]
fn time_commands_replay_to_equal_hours_and_hashes() {
    use crate::clock::DayPhase;
    use crate::sky::SunPath;
    let script = [
        (
            10,
            CommandKind::SetTime {
                hour: DayPhase::from_hours(18.5),
            },
        ),
        (40, CommandKind::SetDayLength { seconds: 60 }),
        (70, CommandKind::SetDayLength { seconds: 0 }),
        (
            100,
            CommandKind::SetTime {
                hour: DayPhase::from_hours(3.0),
            },
        ),
        (130, CommandKind::SetDayLength { seconds: 1440 }),
    ];
    let path = SunPath::default();
    let run = |w: &mut World, s: &mut Session, issue: bool| {
        let mut out = Vec::new();
        for _ in 0..200 {
            if issue {
                for (at, k) in &script {
                    if *at == w.clock.step {
                        assert!(matches!(w.issue(k.clone()), Ok(CommandOutcome::Time(_))));
                    }
                }
            }
            s.advance(w, 1);
            let h = w.clock.hour();
            out.push((h, path.sun_dir(h as f32)));
        }
        out
    };
    let mut a = world();
    a.log.start();
    let mut sa = Session::default();
    sa.hash_steps = true;
    let hours_a = run(&mut a, &mut sa, true);
    assert_eq!(a.log.len(), script.len());
    let mut b = world();
    let mut sb = Session::replay(Default::default(), a.log.take());
    sb.hash_steps = true;
    let hours_b = run(&mut b, &mut sb, false);
    sb.apply_due(&mut b);
    assert_eq!(sb.replay_errors, 0);
    assert_eq!(hours_a, hours_b);
    assert_eq!(sa.step_hashes, sb.step_hashes);
    assert_eq!(a.clock, b.clock);
    assert_eq!(a.state_hash(), b.state_hash());
    // What the script did: 18.5 h at step 10, an hour per 5 s from step
    // 40, stopped from 70 to 130 (03:00 set at 100), then the default.
    assert!((hours_a[10].0 - 18.5).abs() < 1e-3);
    let h69 = hours_a[69].0;
    assert!((hours_a[99].0 - h69).abs() < 1e-9 && h69 > 18.5);
    assert_eq!(hours_a[110].0, 3.0);
    assert!(hours_a[199].0 > 3.0);
    // A different time command gives a different state hash.
    let mut c = world();
    c.issue(CommandKind::SetTime {
        hour: DayPhase::from_hours(18.5),
    })
    .unwrap();
    assert_ne!(c.state_hash(), world().state_hash());
}

/// [`world`] translated by `off` level 0 voxels (whole chunks).
fn world_at(off: IVec3) -> World {
    let mut w = crate::testutil::world(WorldConfig::from_levels(vec![LevelConfig {
        dims: UVec3::splat(4),
        max_trace_distance: f32::INFINITY,
    }]));
    w.recenter_all(off.as_dvec3() / 16.0, &mut Vec::new());
    let coords: Vec<IVec3> = w.levels[0].window_coords().collect();
    for c in coords {
        let p = if c.y < off.y >> 6 {
            PackedChunk::uniform(STONE)
        } else {
            PackedChunk::empty()
        };
        w.insert_packed(0, c, &p).unwrap();
    }
    w
}

/// Brush and gust centres are `i64`, so edits 600 km and 100,000 km out
/// are exact (no clamp plane), survive a recording and replay to the same
/// voxels, relative to their spot, as at the origin.
#[test]
fn far_edits_record_and_replay_exactly() {
    let run = |off: IVec3| {
        let off_m = off.as_dvec3() / 16.0;
        let mut w = world_at(off);
        w.log.start();
        let kinds = [
            CommandKind::Edit(FixedEdit::from_edit(&Edit::Sphere {
                center: off_m + DVec3::new(0.3, -0.2, 0.1),
                radius: 1.3,
                material: 0,
            })),
            CommandKind::Edit(FixedEdit::from_edit(&Edit::Box {
                min: off_m + DVec3::new(-2.0, 0.0, -1.0),
                max: off_m + DVec3::new(-1.0, 1.5, 2.25),
                material: DIRT,
            })),
            CommandKind::Gust(crate::command::gust::GustPreset::blast().command(off_m)),
        ];
        for k in kinds {
            w.issue(k).unwrap();
        }
        let dir =
            std::env::temp_dir().join(format!("lithium-far-{}-{}", std::process::id(), off.x));
        let path = dir.join("far.lithcmd");
        let rec = codec::Recording {
            commands: w.log.take(),
            ..Default::default()
        };
        rec.save(&path).unwrap();
        let back = codec::Recording::load(&path).unwrap();
        std::fs::remove_dir_all(&dir).ok();
        assert_eq!(back, rec);
        let mut r = world_at(off);
        for (step, c) in &back.commands {
            assert_eq!(*step, r.clock.step);
            r.apply_command(c, *step).unwrap();
        }
        let mut voxels = Vec::new();
        for z in -40..40 {
            for y in -40..40 {
                for x in -40..40 {
                    let v = IVec3::new(x, y, z);
                    let m = r.get_voxel(0, off + v);
                    assert_eq!(m, w.get_voxel(0, off + v), "{off}: replay differs at {v}");
                    voxels.push(m);
                }
            }
        }
        voxels
    };
    let home = run(IVec3::ZERO);
    for off in [
        IVec3::new(9_600_000, 0, -9_600_000),
        IVec3::new(1_600_000_000, 64, 0),
    ] {
        assert!(
            run(off) == home,
            "{off}: the far edits differ from the origin's"
        );
    }
}
