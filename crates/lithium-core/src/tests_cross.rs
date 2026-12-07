//! Cross-feature seams of the building system: one world
//! holding placements and an object, then a piece removal, a blast and a
//! brush. Each feature tests itself alone; these check that undo and
//! redo, saves and recordings carry all of them together.

use glam::{DVec3, IVec3};

use crate::command::codec::Recording;
use crate::command::{Command, CommandKind, FixedState, SpawnShape};
use crate::destruct::{DestroyCommand, MAX_DEBRIS_OBJECTS, ToolParams};
use crate::history::EditHistory;
use crate::object::ObjectState;
use crate::object::physics::{PhysicsReport, PhysicsSettings};
use crate::place::RemovePiece;
use crate::place::tests::cmd;
use crate::testutil::mat::{DIRT, STONE};
use crate::{Edit, SaveMeta, Session, SpawnCommand, World};

/// Pillar tops, metres; the pillars' inner faces are at x = +-5 m.
const TOP: f64 = 3.0;

/// The placement test world (patterns registered, stone below y 0) with
/// two stone pillars (x 5..6 m each side, z -1..1 m, `TOP` high).
fn base() -> World {
    let mut w = crate::place::tests::world();
    w.wind = crate::wind::WindField::new(crate::wind::WindSettings::default().calm());
    for x0 in [-6.0, 5.0] {
        w.apply_edit(&Edit::Box {
            min: DVec3::new(x0, 0.0, -1.0),
            max: DVec3::new(x0 + 1.0, TOP, 1.0),
            material: STONE,
        })
        .unwrap();
    }
    w
}

/// What the world holds, record by record (the state hash folds the
/// serial counters too, which only move forward, so undo compares
/// these).
#[derive(Debug, Clone, PartialEq)]
struct Records {
    chunks: Vec<(IVec3, Option<u64>)>,
    placements: Vec<crate::place::PlacementRecord>,
    objects: Vec<(u64, [i64; 7], u32)>,
}

fn records(w: &World) -> Records {
    let mut objects: Vec<_> = w
        .objects
        .iter()
        .map(|(_, o)| {
            // Quantised as the state hash and undo records keep it.
            let f = crate::FixedPose::new(o.state.position, o.state.rotation);
            let (p, r) = (f.position, f.rotation);
            (
                o.serial,
                [
                    p.x,
                    p.y,
                    p.z,
                    r[0] as i64,
                    r[1] as i64,
                    r[2] as i64,
                    r[3] as i64,
                ],
                o.shape.voxel_count,
            )
        })
        .collect();
    objects.sort_unstable_by_key(|o| o.0);
    Records {
        chunks: w
            .edited_level0_chunks()
            .into_iter()
            .map(|c| (c, w.chunk_hash(0, c)))
            // A chunk an undo wrote back to the generator's voxels stays
            // in the edited set; its content is what counts here.
            .filter(|&(c, hash)| {
                let generated = if c.y < 0 {
                    crate::PackedChunk::uniform(STONE)
                } else {
                    crate::PackedChunk::empty()
                };
                hash != Some(crate::state_hash::packed_hash(&generated))
            })
            .collect(),
        placements: w.placements.iter().copied().collect(),
        objects,
    }
}

/// One step of the authority's session: its name, the log length and
/// state hash after it, and the records after it.
struct Step {
    name: &'static str,
    logged: usize,
    hash: u64,
    records: Records,
}

/// The authority's session over [`base`], every step through the history
/// (or, for spawns, which have no undo, issued directly).
/// Returns the history, the world, the records before any step and each
/// step.
fn session() -> (EditHistory, World, Records, Vec<Step>) {
    session_with(|_| {})
}

/// [`session`] with `between` run on the world after every step (a
/// session's physics steps).
fn session_with(mut between: impl FnMut(&mut World)) -> (EditHistory, World, Records, Vec<Step>) {
    let mut w = base();
    w.log.start();
    let mut h = EditHistory::default();
    let start = records(&w);
    let mut steps = Vec::new();
    let mut done = |w: &mut World, name: &'static str| {
        between(w);
        steps.push(Step {
            name,
            logged: w.log.entries.len(),
            hash: w.state_hash(),
            records: records(w),
        });
    };
    // A running-bond wall of dirt bricks.
    let wall = cmd(
        &mut w,
        "brick_running",
        IVec3::new(-40, 0, 40),
        0,
        [3, 3, 0],
    );
    h.place(&mut w, &wall, &[]).unwrap();
    done(&mut w, "place");
    let top_brick = (0..32)
        .rev()
        .map(|y| IVec3::new(-34, y, 41))
        .find(|&v| w.get_voxel(0, v) == DIRT)
        .expect("the wall has a dirt brick at x -34");
    // A ball by the right pillar's outer face.
    let ball = w.allocate_object_serial();
    w.issue(CommandKind::Spawn(SpawnCommand {
        serial: ball,
        shape: SpawnShape::Ball {
            radius: 1024,
            material: STONE,
        },
        state: FixedState::from_state(&ObjectState::at(DVec3::new(6.4, 1.0, 0.0), IVec3::ZERO)),
    }))
    .unwrap();
    done(&mut w, "spawn");
    // Take out the wall's top brick.
    h.remove_piece(&mut w, &RemovePiece { voxel: top_brick })
        .unwrap();
    done(&mut w, "remove a piece");
    // A blast at the left pillar's top.
    let debris = w.allocate_object_serials(MAX_DEBRIS_OBJECTS);
    let plan = w
        .plan_destroy(&DestroyCommand {
            origin: IVec3::new(-88, 47, 8),
            force: 1024,
            dir: IVec3::ZERO,
            tool: ToolParams::ROUND,
            seed: 11,
            serial: Some(debris),
        })
        .unwrap();
    h.destroy(&mut w, plan).unwrap();
    // Its rim's wear rides through every check below (D4: saved, in
    // undo patches and recordings).
    assert!(!w.wear.is_empty(), "the blast wore the rim");
    done(&mut w, "blast at a pillar");
    // Brush a hole in the right pillar's outer face.
    h.apply(
        &mut w,
        &Edit::Sphere {
            center: DVec3::new(95.5, 16.5, 0.5) / 16.0,
            radius: 0.1,
            material: 0,
        },
    )
    .unwrap();
    done(&mut w, "brush the right pillar");
    (h, w, start, steps)
}

/// Assert `got` equals `want` field by field (`what` names the check).
fn same(got: &Records, want: &Records, what: &str) {
    assert_eq!(got.placements, want.placements, "{what}: placements");
    assert_eq!(got.objects, want.objects, "{what}: objects");
    assert_eq!(got.chunks, want.chunks, "{what}: chunks");
}

fn meta() -> SaveMeta {
    SaveMeta {
        seed: 1,
        camera_position: DVec3::ZERO,
        yaw: 0.0,
        pitch: 0.0,
    }
}

/// Save `w` and load it into a fresh [`base`].
fn reload(w: &World, tag: &str) -> World {
    let dir = std::env::temp_dir().join(format!("lithium-cross-{tag}-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("w.lith");
    w.save(&path, &meta()).unwrap();
    let mut w2 = base();
    w2.load_edits(&path).unwrap();
    std::fs::remove_dir_all(&dir).ok();
    w2
}

#[test]
fn every_feature_undoes_and_redoes_together() {
    let (mut h, mut w, start, steps) = session();
    let undoable: Vec<usize> = (0..steps.len())
        .filter(|&i| steps[i].name != "spawn")
        .collect();
    assert_eq!(h.undo_depth(), undoable.len());
    // Undo every step: each brings back the records before it (the
    // spawn stays; it is not undoable).
    // The records after step `i` (`None`: before any) as undo and redo
    // leave them: the ball spawned at step 1 stays.
    let ball: Vec<_> = steps[1]
        .records
        .objects
        .iter()
        .filter(|o| !steps[0].records.objects.contains(o))
        .copied()
        .collect();
    let expect = |i: Option<usize>| -> Records {
        let mut r = i.map_or_else(|| start.clone(), |i| steps[i].records.clone());
        if i.is_none_or(|i| i < 1) {
            r.objects.extend(ball.iter().copied());
            r.objects.sort_unstable_by_key(|o| o.0);
        }
        r
    };
    for &i in undoable.iter().rev() {
        assert!(h.undo(&mut w).unwrap());
        let mut want = expect(i.checked_sub(1));
        let mut got = records(&w);
        // Objects woken by a blast keep their flags; poses
        // are what is compared.
        want.objects.sort_unstable_by_key(|o| o.0);
        got.objects.sort_unstable_by_key(|o| o.0);
        assert_eq!(got.placements, want.placements, "undo of {}", steps[i].name);
        assert_eq!(got.objects, want.objects, "undo of {}", steps[i].name);
        assert_eq!(got.chunks, want.chunks, "undo of {}", steps[i].name);
    }
    // A save and load in the middle keeps the undone world.
    let mid = reload(&w, "undone");
    assert_eq!(mid.state_hash(), w.state_hash());
    assert_eq!(records(&mid), records(&w));
    for &i in &undoable {
        assert!(h.redo(&mut w).unwrap());
        let want = &expect(Some(i));
        let got = records(&w);
        assert_eq!(got.placements, want.placements, "redo of {}", steps[i].name);
        assert_eq!(got.objects, want.objects, "redo of {}", steps[i].name);
        assert_eq!(got.chunks, want.chunks, "redo of {}", steps[i].name);
    }
    assert_eq!(w.state_hash(), steps.last().unwrap().hash);
}

#[test]
fn a_world_holding_every_feature_saves_and_loads() {
    let (_, w, _, steps) = session();
    let w2 = reload(&w, "all");
    assert_eq!(records(&w2), records(&w));
    assert_eq!(w2.state_hash(), steps.last().unwrap().hash);
    assert_eq!(w2.placements.next_serial(), w.placements.next_serial());
    assert_eq!(w2.objects.next_serial(), w.objects.next_serial());
}

#[test]
fn a_recording_of_every_feature_replays_step_by_step() {
    let (_, mut w, _, steps) = session();
    let log = w.log.take();
    for kind in [
        "Place",
        "CheckLoad",
        "Spawn",
        "RemovePiece",
        "Destroy",
        "Edit",
    ] {
        let present = log
            .iter()
            .any(|(_, c)| format!("{:?}", c.kind).starts_with(kind));
        if kind != "CheckLoad" {
            assert!(present, "the log holds a {kind}");
        }
    }
    let start = base();
    let mut rec = Recording {
        patterns: start.patterns.table(),
        commands: log,
        ..Default::default()
    };
    let path = std::env::temp_dir().join(format!("lithium-cross-{}.rec", std::process::id()));
    rec.save(&path).unwrap();
    rec = Recording::load(&path).unwrap();
    std::fs::remove_file(&path).ok();
    let pool = |n| {
        rayon::ThreadPoolBuilder::new()
            .num_threads(n)
            .build()
            .unwrap()
    };
    for threads in [1, 4] {
        let mut r = base();
        let commands = rec.commands.clone();
        pool(threads).install(|| {
            let mut next = 0;
            for s in &steps {
                while next < s.logged {
                    let (tick, c): &(u64, Command) = &commands[next];
                    r.apply_command(c, *tick)
                        .unwrap_or_else(|e| panic!("replaying {:?}: {e}", c.kind));
                    next += 1;
                }
                assert_eq!(records(&r), s.records, "{} on {threads} threads", s.name);
                assert_eq!(r.state_hash(), s.hash, "{} on {threads} threads", s.name);
            }
        });
    }
}

/// A session's `(step, state hash)` list.
type Hashes = Vec<(u64, u64)>;
/// A command log.
type Log = Vec<(u64, Command)>;

/// The authority's session with physics: 30 steps after every command
/// and 240 after the last (debris lands and is stamped). Returns the step hashes, the log and the records at the end.
fn stepped() -> (Hashes, Log, Records, World) {
    let mut session = Session::new(PhysicsSettings::default());
    session.hash_steps = true;
    let mut report = PhysicsReport::default();
    let (_, mut w, _, _) = session_with(|w| {
        for _ in 0..30 {
            session.step(w, &mut report);
        }
    });
    for _ in 0..240 {
        session.step(&mut w, &mut report);
    }
    let log = w.log.take();
    (session.step_hashes, log, records(&w), w)
}

#[test]
fn a_stepped_session_of_every_feature_replays_on_one_and_many_threads() {
    let pool = |n| {
        rayon::ThreadPoolBuilder::new()
            .num_threads(n)
            .build()
            .unwrap()
    };
    let (hashes, log, end, w) = pool(1).install(stepped);
    assert_eq!(pool(4).install(stepped).0, hashes, "the authority repeats");
    for threads in [1, 4] {
        pool(threads).install(|| {
            let mut r = base();
            let mut session = Session::replay(PhysicsSettings::default(), log.clone());
            session.hash_steps = true;
            let mut report = PhysicsReport::default();
            let last = hashes.last().unwrap().0;
            while r.clock.step <= last {
                session.step(&mut r, &mut report);
            }
            assert_eq!(session.replay_errors, 0, "{threads} threads");
            let first = session
                .step_hashes
                .iter()
                .zip(&hashes)
                .find(|(a, b)| a != b);
            assert!(
                first.is_none(),
                "{threads} threads: first divergence {first:?}"
            );
            assert_eq!(records(&r), end, "{threads} threads");
        });
    }
    // The world at the end saves and loads whole.
    let w2 = reload(&w, "stepped");
    same(&records(&w2), &records(&w), "reloaded");
    assert_eq!(w2.state_hash(), w.state_hash());
}

/// A grown trunk (wood with stored grain) leaning towards the pillars: 7 m
/// from z -1.5 m at its foot to -0.6 m at its top.
fn grown_trunk(w: &mut World) {
    for y in 0..112 {
        let z = -24 + y / 8;
        for v in [IVec3::new(0, y, z), IVec3::new(0, y, z - 1)] {
            if v.z == z || y % 8 == 0 {
                w.set_voxel(0, v, crate::testutil::mat::WOOD).unwrap();
                w.set_structure(v, crate::StructureByte::new(1, 0, false).unwrap())
                    .unwrap();
            }
        }
    }
}

/// The same trunk as the generator writes it: a `tree` material, no
/// stored grain.
fn generated_trunk(w: &mut World, m: u8) {
    for y in 0..112 {
        let z = -24 + y / 8;
        for v in [IVec3::new(0, y, z), IVec3::new(0, y, z - 1)] {
            if v.z == z || y % 8 == 0 {
                w.set_voxel(0, v, m).unwrap();
            }
        }
    }
}

#[test]
fn a_generated_trunk_falls_when_cut_and_a_stone_one_stands() {
    // Tree trunks fall when cut; stone overhangs remain standing.
    for (m, falls) in [(crate::testutil::mat::WOOD, true), (STONE, false)] {
        let mut w = base();
        generated_trunk(&mut w, m);
        let objects = w.objects.len();
        let plan = fell_trunk(&mut w);
        let mut h = EditHistory::default();
        h.destroy(&mut w, plan).unwrap();
        assert_eq!(w.objects.len() > objects, falls, "material {m}");
    }
}

/// A pickaxe at the trunk's foot.
fn fell_trunk(w: &mut World) -> crate::destruct::DestroyPlan {
    let serial = w.allocate_object_serials(MAX_DEBRIS_OBJECTS);
    let cmd = crate::testutil::tools::pickaxe()
        .command(IVec3::new(0, 2, -24), glam::Vec3::Z, 1.0, 5)
        .with_serial(serial);
    w.plan_destroy(&cmd).unwrap()
}

/// The authority's run of a grown tree felled between the pillars: step
/// hashes, the log, the records at the end and whether the tree fell as
/// an object.
fn felled() -> (Hashes, Log, Records, bool) {
    let mut w = base();
    grown_trunk(&mut w);
    w.log.start();
    let mut session = Session::new(PhysicsSettings::default());
    session.hash_steps = true;
    let mut report = PhysicsReport::default();
    let mut h = EditHistory::default();
    session.advance(&mut w, 120);
    let plan = fell_trunk(&mut w);
    let objects = w.objects.len();
    h.destroy(&mut w, plan).unwrap();
    let fell = w.objects.len() > objects;
    for _ in 0..480 {
        session.step(&mut w, &mut report);
    }
    (session.step_hashes, w.log.take(), records(&w), fell)
}

#[test]
fn a_felled_tree_replays_on_one_and_many_threads() {
    let pool = |n| {
        rayon::ThreadPoolBuilder::new()
            .num_threads(n)
            .build()
            .unwrap()
    };
    let (hashes, log, end, fell) = pool(1).install(felled);
    assert!(fell, "the trunk fell as an object");
    assert_eq!(pool(4).install(felled).0, hashes);
    for threads in [1, 4] {
        pool(threads).install(|| {
            let mut r = base();
            grown_trunk(&mut r);
            let mut session = Session::replay(PhysicsSettings::default(), log.clone());
            session.hash_steps = true;
            let mut report = PhysicsReport::default();
            let last = hashes.last().unwrap().0;
            while r.clock.step <= last {
                session.step(&mut r, &mut report);
            }
            assert_eq!(session.replay_errors, 0);
            let first = session
                .step_hashes
                .iter()
                .zip(&hashes)
                .find(|(a, b)| a != b);
            assert!(
                first.is_none(),
                "{threads} threads: first divergence {first:?}"
            );
            same(&records(&r), &end, "replayed");
        });
    }
}

/// Every level 0 voxel of `w`'s window (to see that a refused command
/// changed nothing).
fn voxels(w: &World) -> Vec<u8> {
    let coords: Vec<IVec3> = w.levels[0].window_coords().collect();
    let mut out = Vec::new();
    for c in coords {
        let p = w.pack_chunk(0, c);
        out.push(p.map_or(0, |p| crate::state_hash::packed_hash(&p)));
    }
    out.iter().flat_map(|h| h.to_le_bytes()).collect()
}

/// Redo of a felling that made an object larger than a chunk near a full
/// chunk pool: refused whole, never half applied.
#[test]
fn a_large_object_comes_back_whole_or_not_at_all() {
    let mut w = base();
    grown_trunk(&mut w);
    let mut h = EditHistory::default();
    let before: Vec<u64> = w.objects.iter().map(|(_, o)| o.serial).collect();
    let plan = fell_trunk(&mut w);
    h.destroy(&mut w, plan).unwrap();
    let serial = w
        .objects
        .iter()
        .map(|(_, o)| o.serial)
        .find(|s| !before.contains(s))
        .expect("the trunk fell as an object");
    let o = w.objects.get(w.objects.find(serial).unwrap()).unwrap();
    assert!(!o.parts.is_empty(), "larger than one chunk");
    assert!(h.undo(&mut w).unwrap());
    // Leave fewer and fewer chunk slots free: every refused redo leaves
    // the world as it was.
    let undone = voxels(&w);
    let mut hog = Vec::new();
    while let Ok(i) = w.chunks.alloc() {
        hog.push(i);
    }
    let mut redone = false;
    while let Some(i) = hog.pop() {
        w.chunks.free(i);
        match h.redo(&mut w) {
            Ok(done) => {
                assert!(done);
                redone = true;
                break;
            }
            Err(e) => {
                assert_eq!(voxels(&w), undone, "a refused redo ({e}) wrote voxels");
                assert!(!w.has_object(serial));
            }
        }
    }
    assert!(redone);
    assert!(w.has_object(serial));
    assert!(
        !w.objects
            .get(w.objects.find(serial).unwrap())
            .unwrap()
            .parts
            .is_empty()
    );
}

#[test]
fn a_recording_with_undo_and_redo_of_every_feature_replays() {
    let (mut h, mut w, _, _) = session();
    // Undo all but the first step, redo two of them, then undo one
    // again: restores of every record kind go into the log.
    while h.undo_depth() > 1 {
        assert!(h.undo(&mut w).unwrap());
    }
    for _ in 0..2 {
        assert!(h.redo(&mut w).unwrap());
    }
    assert!(h.undo(&mut w).unwrap());
    let end = (records(&w), w.state_hash());
    let start = base();
    let mut rec = Recording {
        patterns: start.patterns.table(),
        commands: w.log.take(),
        ..Default::default()
    };
    let path = std::env::temp_dir().join(format!("lithium-cross-undo-{}.rec", std::process::id()));
    rec.save(&path).unwrap();
    rec = Recording::load(&path).unwrap();
    std::fs::remove_file(&path).ok();
    let mut r = base();
    r.patterns
        .map_recorded(&rec.patterns, &mut rec.commands)
        .unwrap();
    for (tick, c) in &rec.commands {
        r.apply_command(c, *tick)
            .unwrap_or_else(|e| panic!("replaying {:?}: {e}", c.kind));
    }
    same(&records(&r), &end.0, "replayed");
    assert_eq!(r.state_hash(), end.1);
}
