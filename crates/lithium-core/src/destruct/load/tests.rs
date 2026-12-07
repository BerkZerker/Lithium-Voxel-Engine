//! Phase: structural load per piece. A long cantilever drops its outer
//! pieces and keeps the inner ones, a wall on the ground stands, a plank
//! bridge holds within its span and drops past it, removing a pillar
//! drops what it held, undo puts it all back, the result is the same on 1
//! and N threads, and a world without pieces issues no check.

use glam::{IVec3, UVec3};

use super::LoadCheck;
use crate::command::{CommandKind, CommandOutcome};
use crate::config::{LevelConfig, WorldConfig};
use crate::consts::VOXELS_PER_METER;
use crate::edit::Edit;
use crate::packed::PackedChunk;
use crate::place::families::{Bond, Masonry, Plank, PlankLayout};
use crate::place::{PlaceCommand, PlacePose, RemovePiece};
use crate::refs::ChunkRef;
use crate::testutil::mat::{GLASS, MORTAR, PLANK, STONE};
use crate::{EditHistory, World};

/// Stone ground below y = 0, air above; masonry ("wall", stack bond,
/// stone bricks, 1-voxel mortar) and plank ("floor", 4 wide, no gap)
/// patterns.
pub(super) fn world() -> World {
    let mut w = crate::testutil::world(WorldConfig::from_levels(vec![LevelConfig {
        dims: UVec3::splat(4),
        max_trace_distance: f32::INFINITY,
    }]));
    let coords: Vec<IVec3> = w.levels[0].window_coords().collect();
    for c in coords {
        if w.chunk_ref(0, c) != ChunkRef::UNLOADED {
            continue;
        }
        let p = if c.y < 0 {
            PackedChunk::uniform(STONE)
        } else {
            PackedChunk::empty()
        };
        w.insert_packed(0, c, &p).expect("chunk");
    }
    w.patterns
        .register(Masonry::new(
            "wall",
            IVec3::new(8, 4, 4),
            1,
            Bond::Stack,
            [STONE, MORTAR, 0, 0],
        ))
        .expect("wall");
    w.patterns
        .register(Plank {
            name: "floor".into(),
            width: 4,
            thickness: 1,
            gap: 0,
            layout: PlankLayout::Floor,
            materials: [PLANK, 0, 0, 0],
        })
        .expect("floor");
    w.log.start();
    w
}

/// `name` with its local origin at voxel corner `at`.
pub(super) fn command(w: &mut World, name: &str, at: IVec3, extent: [i32; 3]) -> PlaceCommand {
    let pose = PlacePose {
        anchor: at.as_i64vec3() * 256,
        yaw: 0,
    };
    let mut c = w.patterns.command(name, pose, extent).expect("pattern");
    c.serial = w.allocate_placement_serial();
    c
}

fn place(w: &mut World, h: &mut EditHistory, name: &str, at: IVec3, extent: [i32; 3]) {
    let c = command(w, name, at, extent);
    h.place(w, &c, &[]).expect("placed");
}

/// Whether the voxel at `v` is still a placed piece's.
fn piece_at(w: &World, v: IVec3) -> bool {
    let b = w.structure(v);
    w.get_voxel(0, v) != 0 && b.is_built() && b.colour() != 0
}

/// Brick `u` of a stack-bond course whose box starts at `at`: a voxel
/// inside it.
fn brick(at: IVec3, u: i32) -> IVec3 {
    at + IVec3::new(1 + 9 * u + 3, 2, 1)
}

/// A pillar one brick high at `at` and a one-course beam of `n` bricks
/// on it, reaching out along +x.
fn cantilever(w: &mut World, h: &mut EditHistory, n: i32) -> IVec3 {
    place(w, h, "wall", IVec3::ZERO, [1, 1, 0]);
    let beam = IVec3::new(0, 5, 0);
    place(w, h, "wall", beam, [n, 1, 0]);
    beam
}

#[test]
fn a_long_cantilever_drops_its_outer_pieces() {
    let mut w = world();
    let mut h = EditHistory::default();
    let beam = cantilever(&mut w, &mut h, 7);
    // Stone holds 2 pieces out: the brick on the pillar and two beyond
    // it stay, the outer four fall as objects.
    for u in 0..3 {
        assert!(piece_at(&w, brick(beam, u)), "brick {u} fell");
    }
    for u in 3..7 {
        assert!(!piece_at(&w, brick(beam, u)), "brick {u} stands");
        assert_eq!(w.get_voxel(0, brick(beam, u)), 0);
    }
    assert_eq!(w.objects.len(), 4);
    // Their bed joint fell with them; the head joint of the last brick
    // kept stays on it.
    assert_eq!(w.get_voxel(0, beam + IVec3::new(9 * 4 + 3, 0, 1)), 0);
    assert_eq!(w.get_voxel(0, beam + IVec3::new(27, 2, 1)), MORTAR);
    // Undo puts the beam back and deletes the debris.
    assert!(h.undo(&mut w).expect("undo"));
    assert_eq!(w.objects.len(), 0);
    assert!(!piece_at(&w, brick(beam, 0)));
    assert!(h.redo(&mut w).expect("redo"));
    assert_eq!(w.objects.len(), 4);
    assert!(piece_at(&w, brick(beam, 2)) && !piece_at(&w, brick(beam, 3)));
}

#[test]
fn a_cantilever_within_its_limit_stands() {
    let mut w = world();
    let mut h = EditHistory::default();
    let beam = cantilever(&mut w, &mut h, 3);
    for u in 0..3 {
        assert!(piece_at(&w, brick(beam, u)), "brick {u} fell");
    }
    assert_eq!(w.objects.len(), 0);
}

#[test]
fn a_wall_on_the_ground_stands() {
    let mut w = world();
    let mut h = EditHistory::default();
    let at = IVec3::new(-20, 0, 8);
    place(&mut w, &mut h, "wall", at, [6, 5, 0]);
    let log = w.log.entries.len();
    let check = w
        .load_check_for([at >> 3, (at + IVec3::new(54, 25, 4)) >> 3])
        .expect("pieces there");
    let plan = w.plan_load(&check);
    assert!(plan.writes.is_empty() && !plan.capped);
    assert_eq!(plan.pieces, 30);
    assert_eq!(w.objects.len(), 0);
    // Nothing fell, so the history issued no check.
    assert_eq!(w.log.entries.len(), log);
    for c in 0..5 {
        for u in 0..6 {
            assert!(piece_at(&w, brick(at + IVec3::new(0, 5 * c, 0), u)));
        }
    }
}

/// Two one-brick stone pillars and a plank floor across them along +z:
/// boards 4 voxels wide, `inner` unsupported boards between the pillars.
/// Returns the floor's corner and the second pillar's corner.
fn bridge(w: &mut World, h: &mut EditHistory, inner: i32) -> (IVec3, IVec3) {
    let far = IVec3::new(0, 0, 4 * (inner + 1));
    place(w, h, "wall", IVec3::ZERO, [1, 1, 0]);
    place(w, h, "wall", far, [1, 1, 0]);
    let deck = IVec3::new(1, 5, 0);
    place(w, h, "floor", deck, [8, inner + 2, 0]);
    (deck, far)
}

/// A voxel of board `k` of the deck at `deck`.
fn board(deck: IVec3, k: i32) -> IVec3 {
    deck + IVec3::new(4, 0, 4 * k + 1)
}

#[test]
fn a_plank_bridge_holds_within_its_span() {
    let mut w = world();
    let mut h = EditHistory::default();
    // Plank: 4 out, 12 between supports. Ten inner boards are more than
    // two cantilevers (9) but within the span.
    let (deck, _) = bridge(&mut w, &mut h, 10);
    for k in 0..12 {
        assert!(piece_at(&w, board(deck, k)), "board {k} fell");
    }
    assert_eq!(w.objects.len(), 0);
}

#[test]
fn a_plank_bridge_past_its_span_drops_its_middle() {
    let mut w = world();
    let mut h = EditHistory::default();
    let (deck, _) = bridge(&mut w, &mut h, 16);
    // Boards 1-4 and 13-16 hang within 4 of a pillar; 5-12 fall.
    for k in (0..=4).chain(13..=17) {
        assert!(piece_at(&w, board(deck, k)), "board {k} fell");
    }
    for k in 5..=12 {
        assert!(!piece_at(&w, board(deck, k)), "board {k} stands");
    }
}

#[test]
fn removing_a_pillar_drops_what_it_held() {
    let mut w = world();
    let mut h = EditHistory::default();
    let (deck, far) = bridge(&mut w, &mut h, 10);
    assert_eq!(w.objects.len(), 0);
    let out = h
        .remove_piece(
            &mut w,
            &RemovePiece {
                voxel: brick(far, 0),
            },
        )
        .expect("removed");
    assert!(matches!(out, CommandOutcome::PieceRemoved(_)));
    // Now held from the first pillar only: boards 1-4 reach out, the
    // rest fall (the board that lay on the pillar too).
    for k in 0..=4 {
        assert!(piece_at(&w, board(deck, k)), "board {k} fell");
    }
    for k in 5..12 {
        assert!(!piece_at(&w, board(deck, k)), "board {k} stands");
    }
    assert_eq!(w.objects.len(), 7);
    // One undo step brings the pillar and the boards back.
    assert!(h.undo(&mut w).expect("undo"));
    assert_eq!(w.objects.len(), 0);
    for k in 0..12 {
        assert!(piece_at(&w, board(deck, k)), "board {k} not back");
    }
    assert!(piece_at(&w, brick(far, 0)));
}

#[test]
fn a_brush_cutting_a_pillar_drops_what_it_held() {
    let mut w = world();
    let mut h = EditHistory::default();
    let (deck, far) = bridge(&mut w, &mut h, 10);
    let m = VOXELS_PER_METER as f64;
    let e = Edit::Box {
        min: far.as_dvec3() / m,
        max: (far + IVec3::new(9, 5, 4)).as_dvec3() / m,
        material: 0,
    };
    h.apply(&mut w, &e).expect("cut");
    assert!(!piece_at(&w, board(deck, 6)));
    assert!(piece_at(&w, board(deck, 4)));
}

#[test]
fn a_piece_placed_in_the_air_falls() {
    let mut w = world();
    let mut h = EditHistory::default();
    place(&mut w, &mut h, "wall", IVec3::new(0, 40, 0), [2, 1, 0]);
    assert_eq!(w.objects.len(), 2);
    // Glass panes resting on a held deck hold whatever their own limits.
    let (deck, _) = bridge(&mut w, &mut h, 10);
    let pane = deck + IVec3::new(0, 1, 4 * 6);
    w.patterns
        .register(Plank {
            name: "pane".into(),
            width: 4,
            thickness: 1,
            gap: 0,
            layout: PlankLayout::Floor,
            materials: [GLASS, 0, 0, 0],
        })
        .expect("pane");
    place(&mut w, &mut h, "pane", pane, [8, 1, 0]);
    assert!(piece_at(&w, pane + IVec3::new(4, 0, 1)));
    assert_eq!(w.objects.len(), 2);
}

/// The scene of the tests above as one run; returns the state hash and
/// the objects' serials.
fn scene() -> (u64, Vec<u64>) {
    let mut w = world();
    let mut h = EditHistory::default();
    cantilever(&mut w, &mut h, 8);
    let off = IVec3::new(40, 0, 20);
    place(&mut w, &mut h, "wall", off, [1, 1, 0]);
    let far = off + IVec3::new(0, 0, 4 * 17);
    place(&mut w, &mut h, "wall", far, [1, 1, 0]);
    place(
        &mut w,
        &mut h,
        "floor",
        off + IVec3::new(1, 5, 0),
        [8, 18, 0],
    );
    h.remove_piece(
        &mut w,
        &RemovePiece {
            voxel: brick(far, 0),
        },
    )
    .expect("removed");
    let serials = w.objects.iter().map(|(_, o)| o.serial).collect();
    (w.state_hash(), serials)
}

#[test]
fn the_check_is_the_same_on_one_and_many_threads() {
    let run = |n: usize| {
        rayon::ThreadPoolBuilder::new()
            .num_threads(n)
            .build()
            .expect("pool")
            .install(scene)
    };
    let one = run(1);
    assert!(one.1.len() > 10, "{} objects", one.1.len());
    assert_eq!(run(4), one);
    assert_eq!(run(1), one);
}

#[test]
fn a_world_without_pieces_issues_no_check() {
    let mut w = world();
    let mut h = EditHistory::default();
    let m = VOXELS_PER_METER as f64;
    // A brush-built stone beam (built bytes, no pieces) out over air.
    let e = Edit::Box {
        min: IVec3::new(0, 0, 0).as_dvec3() / m,
        max: IVec3::new(80, 4, 4).as_dvec3() / m,
        material: STONE,
    };
    h.apply(&mut w, &e).expect("beam");
    assert!(!w.structure_layer.is_empty());
    assert!(w.structure(IVec3::new(70, 1, 1)).is_built());
    assert_eq!(w.structure(IVec3::new(70, 1, 1)).colour(), 0);
    let e = Edit::Box {
        min: IVec3::new(4, 0, 0).as_dvec3() / m,
        max: IVec3::new(8, 4, 4).as_dvec3() / m,
        material: 0,
    };
    h.apply(&mut w, &e).expect("cut");
    assert!(
        w.log
            .entries
            .iter()
            .all(|(_, c)| !matches!(c.kind, CommandKind::CheckLoad(_)))
    );
    assert_eq!(w.load_check_for([IVec3::ZERO, IVec3::splat(2)]), None);
    assert_eq!(w.get_voxel(0, IVec3::new(70, 1, 1)), STONE);
}

#[test]
fn checks_replay_from_the_log() {
    let mut w = world();
    let mut h = EditHistory::default();
    cantilever(&mut w, &mut h, 7);
    let checks: Vec<LoadCheck> = w
        .log
        .entries
        .iter()
        .filter_map(|(_, c)| match c.kind {
            CommandKind::CheckLoad(c) => Some(c),
            _ => None,
        })
        .collect();
    assert_eq!(checks.len(), 1);
    // The same commands on a fresh world give the same world.
    let mut fresh = world();
    let entries = w.log.entries.clone();
    for (step, c) in &entries {
        fresh.apply_command(c, *step).expect("replayed");
    }
    assert_eq!(fresh.state_hash(), w.state_hash());
}

#[test]
fn checks_replay_whatever_the_authority_reserved() {
    // The authority reserves serials it never uses (a destroy being
    // planned); the pieces a load check drops take serials of the applied
    // range, so a replay names them alike.
    let mut w = world();
    w.allocate_object_serials(crate::destruct::MAX_DEBRIS_OBJECTS);
    let mut h = EditHistory::default();
    cantilever(&mut w, &mut h, 7);
    let serials = |w: &World| {
        let mut s: Vec<u64> = w.objects.iter().map(|(_, o)| o.serial).collect();
        s.sort_unstable();
        s
    };
    let fell = serials(&w);
    assert!(!fell.is_empty());
    assert!(
        fell.iter().all(|&s| crate::serial::is_applied(s)),
        "{fell:?}"
    );
    let mut fresh = world();
    let entries = w.log.entries.clone();
    for (step, c) in &entries {
        fresh.apply_command(c, *step).expect("replayed");
    }
    assert_eq!(serials(&fresh), fell);
    assert_eq!(fresh.state_hash(), w.state_hash());
    // Undo takes them away again (the history finds them by the applied
    // counter).
    assert!(h.undo(&mut w).expect("undo"));
    assert!(w.objects.is_empty());
}
