//! Objects' structure pages: cut, stamp, turned stamps, parking, saves,
//! undo and the command codec carry the bytes.

use glam::{DQuat, DVec3, IVec3, Quat, UVec3};

use super::structure::{grain_turn_table, turn_byte};
use super::*;
use crate::attr::{StructureByte, StructurePage};
use crate::command::codec::{read_command, write_command};
use crate::command::{Command, CommandKind, CutCommand, FixedEdit, FixedPose, FixedState};
use crate::command::{SpawnCommand, SpawnShape};
use crate::config::{LevelConfig, WorldConfig};
use crate::destruct::grain::AXES;
use crate::save::{Reader, SaveMeta, Writer};
use crate::testutil::Rng;
use crate::testutil::mat::STONE;
use crate::{Edit, EditHistory, World};

fn config() -> WorldConfig {
    WorldConfig::from_levels(vec![LevelConfig {
        dims: UVec3::splat(4),
        max_trace_distance: f32::INFINITY,
    }])
}

/// One level of 4^3 chunks: stone below y = 0, air above.
fn world() -> World {
    let mut w = crate::testutil::world(config());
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

/// A box brush over voxels `[lo, hi)`.
fn boxed(lo: IVec3, hi: IVec3) -> FixedEdit {
    let m = crate::consts::VOXELS_PER_METER as f64;
    FixedEdit::from_edit(&Edit::Box {
        min: lo.as_dvec3() / m,
        max: hi.as_dvec3() / m,
        material: 0,
    })
}

/// The block every test cuts: 6 x 3 x 2 voxels of stone.
const LO: IVec3 = IVec3::new(0, -3, 0);
const HI: IVec3 = IVec3::new(6, 0, 2);

/// The byte the tests give voxel `v` of the block: grain X, or the
/// (1, 1, 0) diagonal on odd z; colour from x; built on the top layer.
fn block_byte(v: IVec3) -> StructureByte {
    let grain = if v.z & 1 == 0 { 1 } else { 4 };
    StructureByte::new(grain, 1 + (v.x - LO.x) as u8 % 7, v.y == HI.y - 1).unwrap()
}

/// [`world`] with the block's bytes set.
fn marked_world() -> World {
    let mut w = world();
    for v in voxels(LO, HI) {
        w.set_structure(v, block_byte(v)).unwrap();
    }
    w
}

fn voxels(lo: IVec3, hi: IVec3) -> impl Iterator<Item = IVec3> {
    (lo.z..hi.z).flat_map(move |z| {
        (lo.y..hi.y).flat_map(move |y| (lo.x..hi.x).map(move |x| IVec3::new(x, y, z)))
    })
}

/// Every voxel of the world layer with a non-zero byte, in key order.
fn bytes(w: &World) -> Vec<(IVec3, u8)> {
    let mut out = Vec::new();
    for (key, page) in w.structure_layer.iter() {
        for (i, &b) in page.iter().enumerate() {
            if b != 0 {
                out.push((key * 8 + crate::consts::brick_coord(i).as_ivec3(), b));
            }
        }
    }
    out
}

fn pages(w: &World, serial: u64) -> Vec<StructurePage> {
    match w.objects.find(serial) {
        Some(id) => w.objects.get(id).unwrap().structure.clone(),
        None => w.far_objects.get(serial).unwrap().packed.structure.clone(),
    }
}

/// Cut the block into object `serial` with a command.
fn cut(w: &mut World, serial: u64) {
    let c = CutCommand::at_rest(boxed(LO, HI), serial);
    w.issue(CommandKind::Cut(c)).unwrap();
    assert!(w.objects.find(serial).is_some());
}

fn stamp(w: &mut World, serial: u64, position: DVec3, rotation: Quat) {
    let pose = FixedPose::new(position, rotation);
    w.issue(CommandKind::Stamp { serial, pose }).unwrap();
    assert!(!w.has_object(serial));
}

#[test]
fn a_cut_takes_the_bytes_and_a_stamp_back_restores_them() {
    let mut w = marked_world();
    let before = bytes(&w);
    assert_eq!(before.len(), 36);
    cut(&mut w, 5);
    assert!(w.structure_layer.is_empty(), "the world's copies went");
    let p = pages(&w, 5);
    assert_eq!(p.len(), 1, "the block fits one object brick");
    // Object voxel l came from world voxel origin + l.
    let o = w.objects.get(w.objects.find(5).unwrap()).unwrap();
    let origin = o.state.voxel_origin;
    for v in voxels(LO, HI) {
        let b = super::structure::page_byte(&p, v - origin);
        assert_eq!(b, block_byte(v).0, "voxel {v}");
    }
    let (pos, rot) = (o.state.position, o.state.rotation);
    stamp(&mut w, 5, pos, rot);
    assert_eq!(bytes(&w), before);
}

#[test]
fn a_turned_stamp_keeps_colour_and_built_and_turns_the_grain() {
    let mut w = marked_world();
    cut(&mut w, 2);
    // A quarter turn about +y, centred so voxel centres land on voxel
    // centres (the block's centre of mass is (3, 1.5, 1) object voxels).
    let rot = Quat::from_rotation_y(std::f32::consts::FRAC_PI_2);
    stamp(&mut w, 2, DVec3::new(40.0, 20.5, 40.0) / 16.0, rot);
    let out = bytes(&w);
    assert_eq!(out.len(), 36, "one byte per stamped voxel");
    let table = grain_turn_table(rot);
    // X goes to -z (axis z), (1, 1, 0) to (0, 1, -1).
    assert_eq!((table[1], table[4]), (3, 9));
    for &(v, b) in &out {
        let b = StructureByte(b);
        assert!(w.get_voxel(0, v) != 0);
        // Object x runs along world -z: colour is a function of world z.
        assert_eq!(b.colour(), 1 + (42 - v.z) as u8, "voxel {v}");
        assert_eq!(b.is_built(), v.y == 21, "voxel {v}");
        // Object z (the grain choice) runs along world x.
        let grain = if v.x == 39 { 3 } else { 9 };
        assert_eq!(b.grain(), grain, "voxel {v}");
    }
}

#[test]
fn grain_turns_to_the_nearest_axis() {
    // The identity and quarter turns permute axes exactly.
    let id = grain_turn_table(Quat::IDENTITY);
    assert_eq!(id, std::array::from_fn(|g| g as u8));
    let x90 = grain_turn_table(Quat::from_rotation_x(std::f32::consts::FRAC_PI_2));
    // About +x: y -> z, z -> -y, (1, 1, 1) -> (1, -1, 1).
    assert_eq!((x90[1], x90[2], x90[3], x90[10]), (1, 3, 2, 12));
    // Random turns agree with a float search wherever the nearest axis
    // is clear.
    let mut rng = Rng(11);
    for _ in 0..200 {
        let q = Quat::from_euler(
            glam::EulerRot::YXZ,
            rng.range(-3.2, 3.2),
            rng.range(-3.2, 3.2),
            rng.range(-3.2, 3.2),
        );
        let t = grain_turn_table(q);
        assert_eq!(t[0], 0);
        assert!(t[1..].iter().all(|&g| (1..=13).contains(&g)));
        let dq = DQuat::from_xyzw(q.x as f64, q.y as f64, q.z as f64, q.w as f64);
        for (g, a) in AXES.iter().enumerate() {
            let image = dq * a.as_dvec3().normalize();
            let mut cos: Vec<(f64, usize)> = AXES
                .iter()
                .enumerate()
                .map(|(k, b)| (image.dot(b.as_dvec3().normalize()).abs(), k))
                .collect();
            cos.sort_by(|a, b| b.0.total_cmp(&a.0));
            if cos[0].0 - cos[1].0 > 1e-6 {
                assert_eq!(t[g + 1] as usize, cos[0].1 + 1, "axis {g} under {q}");
            }
        }
    }
    // Colour and built never change.
    let b = StructureByte::new(4, 6, true).unwrap();
    let t = turn_byte(b, &x90);
    assert_eq!((t.grain(), t.colour(), t.is_built()), (6, 6, true));
    let built = StructureByte(StructureByte::BUILT);
    assert_eq!(turn_byte(built, &x90), built);
}

#[test]
fn parking_keeps_the_pages() {
    let mut w = marked_world();
    cut(&mut w, 3);
    let p = pages(&w, 3);
    let hash = w.state_hash();
    let id = w.objects.find(3).unwrap();
    assert_eq!(w.park_object(id), Some(3));
    assert!(w.objects.find(3).is_none());
    assert_eq!(pages(&w, 3), p);
    assert_eq!(w.state_hash(), hash, "parking is storage, not state");
    assert_eq!(w.restore_far_objects(), 1);
    assert_eq!(pages(&w, 3), p);
    assert_eq!(w.state_hash(), hash);
}

#[test]
fn saves_keep_object_pages_live_and_parked() {
    let dir = std::env::temp_dir().join(format!("lithium-objstruct-{}", std::process::id()));
    let path = dir.join("w.lith");
    let mut w = marked_world();
    cut(&mut w, 1);
    // A second object, parked.
    for v in voxels(LO + IVec3::X * 20, HI + IVec3::X * 20) {
        w.set_structure(v, StructureByte::new(13, 2, false).unwrap())
            .unwrap();
    }
    let c = CutCommand::at_rest(boxed(LO + IVec3::X * 20, HI + IVec3::X * 20), 4);
    w.issue(CommandKind::Cut(c)).unwrap();
    w.park_object(w.objects.find(4).unwrap()).unwrap();
    let (p1, p4) = (pages(&w, 1), pages(&w, 4));
    assert!(!p1.is_empty() && !p4.is_empty());
    let meta = SaveMeta {
        seed: 3,
        camera_position: DVec3::ZERO,
        yaw: 0.0,
        pitch: 0.0,
    };
    w.save(&path, &meta).unwrap();
    let (w2, _, _) = World::load(&path, config(), crate::testutil::palette()).unwrap();
    assert_eq!(pages(&w2, 1), p1);
    assert_eq!(pages(&w2, 4), p4);
    assert_eq!(w2.state_hash(), w.state_hash());
    std::fs::remove_dir_all(&dir).ok();
}

#[test]
fn undo_and_redo_of_a_cut_move_the_bytes_both_ways() {
    let mut w = marked_world();
    let mut h = EditHistory::default();
    let before = bytes(&w);
    let c = CutCommand::at_rest(boxed(LO, HI), 7);
    h.cut(&mut w, &c).unwrap();
    let p = pages(&w, 7);
    assert!(w.structure_layer.is_empty() && !p.is_empty());
    assert!(h.undo(&mut w).unwrap());
    assert!(!w.has_object(7));
    assert_eq!(bytes(&w), before);
    assert!(h.redo(&mut w).unwrap());
    assert_eq!(pages(&w, 7), p);
    assert!(w.structure_layer.is_empty());
    assert!(h.undo(&mut w).unwrap());
    assert_eq!(bytes(&w), before);
}

/// A packed grid with pages in a scrambled order, a duplicate and bytes
/// on air: spawning keeps only the valid bytes, in brick order.
fn scrambled() -> PackedChunk {
    let mut p = pack_dense(|v| if v.x < 4 && v.y < 4 { STONE } else { 0 });
    let page = |brick: u16, b: u8| StructurePage {
        brick,
        bytes: Box::new([b; crate::consts::BRICK_VOXELS]),
    };
    p.structure = vec![page(8, 0x21), page(0, 0x93), page(0, 0x11), page(600, 1)];
    p
}

#[test]
fn spawned_pages_are_cleaned_and_round_trip_through_the_codec() {
    let mut w = world();
    let spawn = CommandKind::Spawn(SpawnCommand {
        serial: 9,
        shape: SpawnShape::Voxels(Box::new(scrambled())),
        state: FixedState::from_state(&ObjectState::at(DVec3::new(0.0, 4.0, 0.0), IVec3::ZERO)),
    });
    // The codec writes the pages as given.
    let cmd = Command::local(spawn.clone());
    let mut wr = Writer(Vec::new());
    write_command(&mut wr, &cmd).unwrap();
    let back = read_command(&mut Reader(wr.0.as_slice()));
    // Out of order and on air: the reader refuses them.
    assert!(back.is_err());

    w.issue(spawn).unwrap();
    let p = pages(&w, 9);
    assert_eq!(p.len(), 1);
    assert_eq!(p[0].brick, 0);
    for (i, &b) in p[0].bytes.iter().enumerate() {
        let c = crate::consts::brick_coord(i);
        assert_eq!(b, if c.x < 4 && c.y < 4 { 0x93 } else { 0 });
    }

    // A packed object (valid pages) round-trips through spawn and
    // restore records.
    let (packed, state) = w.pack_object_by_serial(9).unwrap();
    assert_eq!(packed.structure, p);
    let restore = CommandKind::Restore(Box::new(crate::command::Restore {
        create: vec![crate::command::ObjectRecord {
            serial: 9,
            packed: packed.clone(),
            state: FixedState::from_state(&state),
        }],
        ..Default::default()
    }));
    for kind in [
        CommandKind::Spawn(SpawnCommand {
            serial: 9,
            shape: SpawnShape::Voxels(Box::new(packed)),
            state: FixedState::from_state(&state),
        }),
        restore,
    ] {
        let cmd = Command::local(kind);
        let mut wr = Writer(Vec::new());
        write_command(&mut wr, &cmd).unwrap();
        let back = read_command(&mut Reader(wr.0.as_slice())).unwrap();
        assert_eq!(back, cmd);
    }
}

#[test]
fn object_pages_enter_the_state_hash_only_when_present() {
    let mut a = world();
    let mut b = marked_world();
    // Equal voxels, different bytes, but both worlds' layers end empty.
    cut(&mut a, 1);
    cut(&mut b, 1);
    assert!(a.structure_layer.is_empty() && b.structure_layer.is_empty());
    assert_ne!(a.state_hash(), b.state_hash());
    assert!(pages(&a, 1).is_empty());
}
