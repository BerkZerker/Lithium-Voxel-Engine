//! Many real debris objects (as amended): the object threshold, the
//! per-event and world caps in key order, and a blast's rubble stepped
//! and stamped the same on 1 and N threads.

use glam::{IVec3, Vec3};

use super::debris::{self, DebrisKind, Fate, Piece};
use super::props::PostTables;
use super::tests::{empty_world, paint};
use super::*;
use crate::EditHistory;
use crate::materials::MaterialRegistry;
use crate::object::physics::{PhysicsSettings, Proposal};
use crate::object::{MAX_OBJECTS, ObjectState, pack_dense};
use crate::observe::ParticleSources;
use crate::testutil::mat::STONE;

const BRICK: u8 = 2;
const FILLER: u8 = 3;
const BRICK_VOX: IVec3 = IVec3::new(8, 4, 4);

/// Stone ground and bricks the blast cannot break, in a filler it clears
/// whole (as the `rubble_blast` example).
fn rubble_materials() -> MaterialRegistry {
    MaterialRegistry::from_toml(
        r#"
[[material]]
name = "air"

[[material]]
name = "stone"
albedo = [0.5, 0.5, 0.5]
[material.physics]
drain = 1000.0
density = 2600.0
debris = "rigid"
decay_per_m = 1.0

[[material]]
name = "brick"
albedo = [0.5, 0.5, 0.5]
[material.physics]
drain = 1000.0
density = 1900.0
debris = "rigid"
decay_per_m = 1.0

[[material]]
name = "filler"
albedo = [0.5, 0.5, 0.5]
[material.physics]
drain = 0.01
brittleness = 1.0
density = 300.0
debris = "vanish"
decay_per_m = 1.0
noise = 0.0
"#,
    )
    .unwrap()
}

/// `shape` bricks (x, y, z) one voxel apart in filler on stone ground;
/// returns the world and the charge (a filler voxel at the centre).
fn rubble_world(shape: IVec3) -> (World, IVec3) {
    let mut w = empty_world();
    w.materials = rubble_materials();
    paint(&mut w, IVec3::splat(-64), IVec3::new(64, 0, 64), |_| STONE);
    let pitch = BRICK_VOX + 1;
    let size = shape * pitch + 1;
    let lo = IVec3::new(-size.x / 2, 0, -size.z / 2);
    paint(&mut w, lo, lo + size, |v| {
        let d = v - lo - 1;
        let inside = d.rem_euclid(pitch).cmplt(BRICK_VOX).all() && d.cmpge(IVec3::ZERO).all();
        if inside { BRICK } else { FILLER }
    });
    (w, lo + (shape / 2) * pitch)
}

fn stone_piece(n: usize, key: u32) -> Piece {
    Piece {
        voxels: (0..n as i32)
            .map(|i| (IVec3::new(i, 0, 0), STONE))
            .collect(),
        key,
        kind: DebrisKind::Floating,
    }
}

#[test]
fn pieces_from_sixteen_voxels_are_objects_smaller_ones_remnants() {
    let t = PostTables::new(&crate::testutil::palette());
    assert_eq!(ORPHAN_VOXELS, 16);
    let pieces = [stone_piece(15, 0), stone_piece(16, 1), stone_piece(8, 2)];
    let (fates, used) = debris::classify(&pieces, &t, MAX_DEBRIS_OBJECTS);
    assert_eq!(fates, [Fate::Delete, Fate::Object, Fate::Delete]);
    assert_eq!(used, 1);
}

#[test]
fn past_the_event_cap_pieces_fall_in_key_order() {
    let t = PostTables::new(&crate::testutil::palette());
    // Equal sizes: the lowest keys win; a bigger piece first of all.
    let pieces = [
        stone_piece(20, 3),
        stone_piece(20, 1),
        stone_piece(40, 9),
        stone_piece(20, 0),
        stone_piece(20, 2),
    ];
    let (fates, used) = debris::classify(&pieces, &t, 3);
    assert_eq!(used, 3);
    assert_eq!(
        fates,
        [
            Fate::Delete,
            Fate::Object,
            Fate::Object,
            Fate::Object,
            Fate::Delete
        ]
    );
}

#[test]
fn a_blast_frees_every_brick_as_an_object() {
    let (mut w, charge) = rubble_world(IVec3::new(4, 2, 3));
    let serial = w.allocate_object_serials(MAX_DEBRIS_OBJECTS);
    let cmd = crate::testutil::tools::blast()
        .command(charge, Vec3::ZERO, 2.0, 1)
        .with_serial(serial);
    let plan = w.plan_destroy(&cmd).unwrap();
    assert_eq!(plan.debris.len(), 24, "{:?}", plan.report);
    let report = EditHistory::default().destroy(&mut w, plan).unwrap();
    assert_eq!(report.objects, 24);
    for s in serial..serial + 24 {
        let id = w.objects.find(s).expect("every brick is an object");
        assert_eq!(w.objects.get(id).unwrap().shape.voxel_count, 128);
    }
}

/// Past the world's object cap, the event's first pieces (plan order,
/// `serial + i`) are made and the rest fall as remnants.
#[test]
fn past_the_world_cap_the_rest_fall_as_remnants() {
    let (mut w, charge) = rubble_world(IVec3::new(4, 1, 2));
    let speck = pack_dense(|v| if v == IVec3::ZERO { STONE } else { 0 });
    let room = 3;
    for i in 0..MAX_OBJECTS - room {
        let at = glam::DVec3::new(
            (i % 64) as f64 * 0.1 - 3.2,
            5.0,
            (i / 64) as f64 * 0.1 - 3.2,
        );
        w.add_object(&speck, ObjectState::at(at, IVec3::ZERO))
            .unwrap();
    }
    w.observe.enable_particles();
    let serial = w.allocate_object_serials(MAX_DEBRIS_OBJECTS);
    let cmd = crate::testutil::tools::blast()
        .command(charge, Vec3::ZERO, 2.0, 1)
        .with_serial(serial);
    let plan = w.plan_destroy(&cmd).unwrap();
    assert_eq!(plan.debris.len(), 8);
    assert!(plan.remnants.is_empty(), "the filler vanishes as broken");
    let refused: Vec<(IVec3, u8)> = plan.debris[room..]
        .iter()
        .flat_map(|p| p.voxels.iter().copied())
        .collect();
    EditHistory::default().destroy(&mut w, plan).unwrap();
    assert_eq!(w.objects.len(), MAX_OBJECTS);
    for i in 0..8 {
        assert_eq!(w.objects.find(serial + i).is_some(), i < room as u64, "{i}");
    }
    let mut sources = ParticleSources::default();
    w.observe.take_particle_sources(&mut sources);
    let fell: Vec<_> = sources
        .remnants
        .iter()
        .flat_map(|b| b.voxels.clone())
        .collect();
    let mut want = refused;
    want.sort_unstable_by_key(|(v, _)| (v.z, v.y, v.x));
    assert_eq!(fell, want, "the refused bricks fall as remnants");
}

/// More stamps due than `stamps_per_step`: they are proposed in serial
/// order and the session stamps that many, the lowest serials.
#[test]
fn stamps_past_the_step_cap_go_by_serial() {
    let (mut w, _) = rubble_world(IVec3::ONE);
    let speck = pack_dense(|v| if v == IVec3::ZERO { STONE } else { 0 });
    let at = |i: usize| {
        let p = glam::DVec3::new(2.0 + 0.5 * i as f64, 1.0 / 32.0, 2.0);
        ObjectState::at(p, IVec3::ZERO)
    };
    let ids: Vec<_> = (0..5)
        .map(|i| w.add_object(&speck, at(i)).unwrap())
        .collect();
    w.remove_object(ids[0]).unwrap();
    w.remove_object(ids[1]).unwrap();
    // Newer serials in the lowest slots.
    w.add_object(&speck, at(5)).unwrap();
    w.add_object(&speck, at(6)).unwrap();
    for id in w.objects.ids() {
        let o = w.objects.get_mut(id).unwrap();
        o.sleeping = true;
        o.rest_steps = 10_000;
    }
    let settings = PhysicsSettings {
        stamps_per_step: 2,
        ..Default::default()
    };
    let mut out = Vec::new();
    crate::object::physics::ObjectPhysics::new(settings).proposals(&w, &mut out);
    let serials: Vec<u64> = out
        .iter()
        .map(|p| match p {
            Proposal::Stamp(id) => w.objects.get(*id).unwrap().serial,
            Proposal::Despawn(_) => panic!("nothing fell out"),
            Proposal::Shed(_) => panic!("nothing holds leaves"),
        })
        .collect();
    let mut sorted = serials.clone();
    sorted.sort_unstable();
    assert_eq!(serials.len(), 5);
    assert_eq!(serials, sorted, "over the cap: serial order");
    let mut session = crate::Session::new(settings);
    let report = session.advance(&mut w, 1);
    assert_eq!(report.stamped, 2);
    let left: Vec<u64> = (serials[0]..=serials[4])
        .filter(|&s| w.objects.find(s).is_some())
        .collect();
    assert_eq!(left, serials[2..], "the two lowest serials stamped");
}

/// A blast's rubble, stepped through the session (sleep, capped stamps)
/// on a 1-thread and a 4-thread pool, ends bit-identical.
#[test]
fn blast_rubble_is_the_same_on_one_and_many_threads() {
    let run_on = |threads: usize| {
        let pool = rayon::ThreadPoolBuilder::new()
            .num_threads(threads)
            .build()
            .unwrap();
        let (mut w, charge) = rubble_world(IVec3::new(3, 3, 2));
        let serial = w.allocate_object_serials(MAX_DEBRIS_OBJECTS);
        let mut cmd = crate::testutil::tools::blast()
            .command(charge, Vec3::ZERO, 2.0, 1)
            .with_serial(serial);
        cmd.tool.throw /= 8;
        let plan = w.plan_destroy(&cmd).unwrap();
        EditHistory::default().destroy(&mut w, plan).unwrap();
        assert_eq!(w.objects.len(), 18);
        let mut session = crate::Session::new(PhysicsSettings {
            stamp_after: Some(60),
            stamps_per_step: 2,
            ..Default::default()
        });
        let report = pool.install(|| session.advance(&mut w, 600));
        (w.state_hash(), report.stamped, w.objects.len())
    };
    let one = run_on(1);
    assert_eq!(one, run_on(4));
    assert!(one.1 > 0, "some rubble stamped back: {one:?}");
}
