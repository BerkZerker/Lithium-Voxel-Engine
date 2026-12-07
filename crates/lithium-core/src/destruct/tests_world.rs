//! Destruction through the world: commands, undo, wear, saves, replay
//! (`destruction-math.md` §18).

use glam::{DVec3, IVec3, Vec3};

use super::tests::{empty_world, paint, random_command, random_world};
use super::*;
use crate::command::{Command, CommandKind, codec::Recording};
use crate::materials::*;
use crate::object::physics::{PhysicsReport, PhysicsSettings};
use crate::object::{ObjectState, pack_dense};
use crate::raycast::Ray;
use crate::testutil::Rng;
use crate::testutil::mat::*;
use crate::{EditHistory, Session};

/// Every level 0 voxel in `lo..hi`.
fn voxels(w: &World, lo: IVec3, hi: IVec3) -> Vec<u8> {
    let mut out = Vec::new();
    for z in lo.z..hi.z {
        for y in lo.y..hi.y {
            for x in lo.x..hi.x {
                out.push(w.get_voxel(0, IVec3::new(x, y, z)));
            }
        }
    }
    out
}

const LO: IVec3 = IVec3::splat(-64);
const HI: IVec3 = IVec3::splat(64);

fn stone_world() -> World {
    let mut w = empty_world();
    paint(
        &mut w,
        IVec3::new(-64, -64, -64),
        IVec3::new(64, 0, 64),
        |v| {
            if v.y > -12 { DIRT } else { STONE }
        },
    );
    w
}

#[test]
fn undo_and_redo_of_a_destroy_restore_the_voxels() {
    let mut w = random_world(21, 24);
    let mut h = EditHistory::default();
    let mut rng = Rng(3);
    let before = voxels(&w, LO, HI);
    let cmd = random_command(&w, &mut rng, 3.0);
    let plan = w.plan_destroy(&cmd).unwrap();
    assert!(!plan.writes.is_empty());
    let written: Vec<IVec3> = plan.writes.keys().collect();
    let report = h.destroy(&mut w, plan).unwrap();
    assert!(report.broken > 0);
    let after = voxels(&w, LO, HI);
    assert_ne!(before, after);
    assert!(h.undo(&mut w).unwrap());
    assert_eq!(voxels(&w, LO, HI), before);
    // (Heals of the variants the undo wrote back: lithium-sim's
    // `undo_brings_back_damage_that_heals`.)
    assert!(!written.is_empty());
    assert!(h.redo(&mut w).unwrap());
    assert_eq!(voxels(&w, LO, HI), after);
    // Coarse levels and pools stay consistent: undoing twice is a no-op
    // on the voxels.
    assert!(h.undo(&mut w).unwrap());
    assert_eq!(voxels(&w, LO, HI), before);
}

#[test]
fn saves_keep_the_voxels_and_the_wear() {
    let mut w = stone_world();
    let mut h = EditHistory::default();
    let explosive = crate::testutil::tools::blast();
    let cmd = explosive.command(IVec3::new(5, -14, 3), Vec3::NEG_Y, 4.0, 2);
    let plan = w.plan_destroy(&cmd).unwrap();
    assert!(plan.report.damaged > 100 && plan.report.broken > 100);
    h.destroy(&mut w, plan).unwrap();
    assert!(!w.wear.is_empty(), "the blast wore the crater's rim");
    let dir = std::env::temp_dir().join(format!("lithium-destruct-{}", std::process::id()));
    let path = dir.join("damaged.lith");
    w.save(
        &path,
        &crate::SaveMeta {
            seed: 1,
            camera_position: DVec3::ZERO,
            yaw: 0.0,
            pitch: 0.0,
        },
    )
    .unwrap();
    let mut loaded = empty_world();
    loaded.load_edits(&path).unwrap();
    // What the streamer does: stored chunks back in, the rest generated
    // (empty here).
    for c in loaded.levels[0].window_coords().collect::<Vec<_>>() {
        if loaded.restore_stored(0, c).is_none() {
            loaded
                .insert_packed(0, c, &crate::PackedChunk::empty())
                .unwrap();
        }
    }
    std::fs::remove_dir_all(&dir).ok();
    // Parked by the load, back as the chunks came in (a joining peer's
    // world is a save, D4).
    assert!(loaded.wear.parked().next().is_none());
    assert_eq!(
        loaded.wear.entries().collect::<Vec<_>>(),
        w.wear.entries().collect::<Vec<_>>()
    );
    let a = voxels(&w, LO, HI);
    let b = voxels(&loaded, LO, HI);
    if let Some(i) = (0..a.len()).find(|&i| a[i] != b[i]) {
        let n = (HI - LO).x as usize;
        let v = LO + IVec3::new((i % n) as i32, ((i / n) % n) as i32, (i / (n * n)) as i32);
        panic!("voxel {v}: saved {} loaded {}", a[i], b[i]);
    }
}

#[test]
fn events_touching_unloaded_terrain_are_refused() {
    let mut w = stone_world();
    let before = voxels(&w, LO, HI);
    // Near the window's edge: the event's box leaves it.
    let cmd = crate::testutil::tools::blast().command(IVec3::new(120, -14, 0), Vec3::Y, 4.0, 1);
    assert_eq!(
        w.destroy_job(&cmd).err(),
        Some(crate::CommandError::Unloaded)
    );
    assert_eq!(
        w.issue(CommandKind::Destroy(cmd)).err(),
        Some(crate::CommandError::Unloaded)
    );
    assert_eq!(voxels(&w, LO, HI), before);
}

#[test]
fn a_stale_plan_is_recomputed() {
    let mut w = stone_world();
    let cmd = crate::testutil::tools::blast().command(IVec3::new(0, -14, 0), Vec3::Y, 2.0, 1);
    let stale = w.plan_destroy(&cmd).unwrap();
    // The world changes inside the region before the plan applies.
    w.set_voxel(0, IVec3::new(0, -15, 0), AIR).unwrap();
    assert!(!w.destroy_plan_current(&stale));
    let fresh = w.plan_destroy(&cmd).unwrap();
    let mut a = w.clone();
    let mut h = EditHistory::default();
    h.destroy(&mut a, stale).unwrap();
    let mut b = w.clone();
    b.issue(CommandKind::Destroy(cmd)).unwrap();
    assert_eq!(voxels(&a, LO, HI), voxels(&b, LO, HI));
    assert_ne!(fresh.writes.len(), 0);
}

#[test]
fn destroy_commands_round_trip_through_recordings() {
    let cmd = crate::testutil::tools::bore().command(
        IVec3::new(-3, 7, 120),
        Vec3::new(0.3, -0.2, 0.9),
        1.0,
        77,
    );
    let rec = Recording {
        seed: 3,
        commands: vec![(12, Command::local(CommandKind::Destroy(cmd)))],
        ..Default::default()
    };
    let dir = std::env::temp_dir().join(format!("lithium-destruct-rec-{}", std::process::id()));
    let path = dir.join("r.lcmd");
    rec.save(&path).unwrap();
    let back = Recording::load(&path).unwrap();
    std::fs::remove_dir_all(&dir).ok();
    assert_eq!(back, rec);
}

/// A scripted session: destroys computed on `threads` worker threads
/// from copies taken when issued, applied a few steps later (a stale one
/// recomputed), with a brush edit in between. Returns the per-step hashes
/// and the log.
type StepHashes = Vec<(u64, u64)>;

fn scripted(threads: usize) -> (StepHashes, Vec<(u64, Command)>) {
    let mut w = random_world(31, 24);
    w.log.start();
    let mut session = Session::new(PhysicsSettings::default());
    session.hash_steps = true;
    let mut h = EditHistory::default();
    let mut rng = Rng(8);
    let mut report = PhysicsReport::default();
    let mut made_any = false;
    for round in 0..4 {
        // Issue a batch of events from copies of the world now.
        // Each with serials for its debris objects (the authority's).
        let cmds: Vec<DestroyCommand> = (0..6)
            .map(|_| {
                let serial = w.allocate_object_serials(MAX_DEBRIS_OBJECTS);
                random_command(&w, &mut rng, 2.5).with_serial(serial)
            })
            .collect();
        let jobs: Vec<DestroyJob> = cmds.iter().map(|c| w.destroy_job(c).unwrap()).collect();
        let mut plans: Vec<Option<DestroyPlan>> = vec![None; jobs.len()];
        std::thread::scope(|s| {
            let chunk = jobs.len().div_ceil(threads);
            for (js, ps) in jobs.chunks(chunk).zip(plans.chunks_mut(chunk)) {
                s.spawn(move || {
                    let mut scratch = DestroyScratch::default();
                    for (j, p) in js.iter().zip(ps.iter_mut()) {
                        *p = Some(j.run(&mut scratch));
                    }
                });
            }
        });
        // Meanwhile the world moves on (and an edit lands in the box of
        // the first event, so its plan goes stale).
        for _ in 0..(5 + round) {
            session.step(&mut w, &mut report);
        }
        let e = crate::Edit::Sphere {
            center: cmds[0].origin.as_dvec3() / 16.0,
            radius: 0.3,
            material: GRAVEL,
        };
        h.apply(&mut w, &e).unwrap();
        for plan in plans.into_iter().flatten() {
            made_any |= h.destroy(&mut w, plan).unwrap().objects > 0;
            session.step(&mut w, &mut report);
        }
        if round == 2 {
            h.undo(&mut w).unwrap();
        }
    }
    // Step on past the wear's fades.
    let fade = crate::testutil::tools::blast().params().fade_steps() as u64;
    for _ in 0..(WEAR_STAGES as u64 + 1) * fade {
        session.step(&mut w, &mut report);
    }
    session.apply_due(&mut w);
    assert!(
        !w.objects.is_empty() || made_any,
        "the script makes debris objects"
    );
    (session.step_hashes, w.log.take())
}

#[test]
fn replays_match_with_1_and_8_threads() {
    let (h1, log1) = scripted(1);
    let (h8, log8) = scripted(8);
    assert_eq!(log1, log8);
    assert_eq!(h1, h8);
    assert!(
        log1.iter()
            .any(|(_, c)| matches!(c.kind, CommandKind::Destroy(_)))
    );
    // A replay of the log (every destroy recomputed in place) gives the
    // same hash at every step.
    let mut w = random_world(31, 24);
    let mut session = Session::replay(PhysicsSettings::default(), log1);
    session.hash_steps = true;
    let mut report = PhysicsReport::default();
    let end = h1.last().unwrap().0;
    while w.clock.step <= end {
        session.step(&mut w, &mut report);
    }
    assert_eq!(session.replay_errors, 0);
    assert_eq!(session.step_hashes, h1);
}

#[test]
fn object_mass_follows_material_density() {
    let mut w = empty_world();
    let shape = |m: u8| {
        pack_dense(move |v| {
            if v.cmplt(IVec3::new(16, 8, 8)).all() {
                m
            } else {
                0
            }
        })
    };
    let state = ObjectState::at(DVec3::new(0.0, 4.0, 0.0), IVec3::ZERO);
    let stone = w.add_object(&shape(STONE), state).unwrap();
    let wood = w.add_object(&shape(WOOD), state).unwrap();
    let (ms, mw) = (
        w.objects.get(stone).unwrap().mass,
        w.objects.get(wood).unwrap().mass,
    );
    // 1024 voxels = 0.25 m^3.
    assert!((ms - 2600.0 * 0.25).abs() < 0.01, "{ms}");
    assert!((mw - 600.0 * 0.25).abs() < 0.01, "{mw}");
    // A two-material object's centre of mass sits towards the dense half.
    let half = pack_dense(|v| {
        if v.cmplt(IVec3::new(16, 8, 8)).all() {
            if v.x < 8 { STONE } else { WOOD }
        } else {
            0
        }
    });
    let id = w.add_object(&half, state).unwrap();
    assert!(w.objects.get(id).unwrap().shape.com.x < 8.0 * 0.9);
}

#[test]
fn the_aim_skips_foliage_and_air() {
    let mut w = stone_world();
    // Grass blades on the dirt surface (y = -1 is the top dirt voxel).
    paint(&mut w, IVec3::new(-8, 0, -8), IVec3::new(8, 6, 8), |_| {
        GRASS_BLADE
    });
    let hit = w.destroy_aim(Ray::new(Vec3::new(0.03, 2.0, 0.03), Vec3::NEG_Y), 10.0);
    assert_eq!(hit, Some(IVec3::new(0, -1, 0)));
    let slanted = w.destroy_aim(
        Ray::new(Vec3::new(-1.0, 1.0, 0.2), Vec3::new(1.0, -1.0, 0.0)),
        10.0,
    );
    assert_eq!(slanted.map(|v| v.y), Some(-1));
    assert_eq!(
        w.destroy_aim(Ray::new(Vec3::new(0.0, 2.0, 0.0), Vec3::Y), 10.0),
        None
    );
    // A direction with a zero component from a point on a voxel face of
    // that axis.
    let flat = w.destroy_aim(
        Ray::new(Vec3::new(-1.0, 1.0, 0.0), Vec3::new(1.0, -1.0, 0.0)),
        10.0,
    );
    assert_eq!(flat.map(|v| v.y), Some(-1));
}

#[test]
fn foliage_is_cleared_but_carries_no_force_into_the_ground() {
    // Walls of grass blades 5 voxels tall on dirt.
    let mut w = stone_world();
    paint(
        &mut w,
        IVec3::new(-64, 0, -64),
        IVec3::new(64, 5, 64),
        |v| {
            if (v.x + 3 * v.z).rem_euclid(5) == 0 {
                GRASS_BLADE
            } else {
                AIR
            }
        },
    );
    let mut bare = stone_world();
    let cmd = crate::testutil::tools::blast().command(IVec3::new(0, -1, 0), Vec3::NEG_Y, 2.0, 1);
    let with = w.plan_destroy(&cmd).unwrap();
    let without = bare.plan_destroy(&cmd).unwrap();
    // The ground breaks exactly as without grass.
    let ground = |p: &DestroyPlan| p.report.broken_by_material[DIRT as usize];
    assert_eq!(ground(&with), ground(&without));
    assert!(with.report.broken_by_material[GRASS_BLADE as usize] > 100);
    let mut h = EditHistory::default();
    h.destroy(&mut w, with).unwrap();
    h.destroy(&mut bare, without).unwrap();
    // No blade floats over a hole.
    for z in -48..48 {
        for x in -48..48 {
            if w.get_voxel(0, IVec3::new(x, -1, z)) == AIR {
                for y in 0..5 {
                    assert_eq!(w.get_voxel(0, IVec3::new(x, y, z)), AIR, "{x} {y} {z}");
                }
            }
        }
    }
}
