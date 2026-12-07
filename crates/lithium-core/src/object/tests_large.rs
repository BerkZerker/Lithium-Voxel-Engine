//! Objects larger than one chunk: their voxels across chunks, packing,
//! saves and recordings, tracing, and a 12 m object that falls, collides
//! and stamps.

use glam::{DVec3, IVec3, UVec3, Vec3};

use super::cut::pack_voxels;
use super::physics::PhysicsSettings;
use super::*;
use crate::attr::StructureByte;
use crate::command::{CommandKind, FixedState, SpawnCommand, SpawnShape};
use crate::config::{LevelConfig, WorldConfig};
use crate::testutil::mat::{STONE, WOOD};
use crate::{PackedChunk, World};

/// 4³ chunks (voxels -128..128), stone below y = 0, calm air.
fn world() -> World {
    let mut w = crate::testutil::world(WorldConfig::from_levels(vec![LevelConfig {
        dims: UVec3::splat(4),
        max_trace_distance: f32::INFINITY,
    }]));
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

/// An L of wood, 12 m long and 3 m high, 0.5 m thick, with grain along
/// its arms: global voxels from `at`.
fn ell(at: IVec3) -> (Vec<(IVec3, u8)>, Vec<StructureByte>) {
    let mut v = Vec::new();
    let mut b = Vec::new();
    for z in 0..8 {
        for y in 0..8 {
            for x in 0..192 {
                v.push((at + IVec3::new(x, y, z), WOOD));
                b.push(StructureByte::new(1, 0, false).unwrap());
            }
        }
        for y in 8..48 {
            for x in 0..8 {
                v.push((at + IVec3::new(x, y, z), WOOD));
                b.push(StructureByte::new(2, 0, false).unwrap());
            }
        }
    }
    (v, b)
}

#[test]
fn a_large_object_keeps_its_voxels_and_bytes_across_chunks() {
    let mut w = world();
    let (voxels, bytes) = ell(IVec3::new(-100, 10, 0));
    let (packed, lo) = pack_voxels(&voxels, &bytes, |m| m != 0).unwrap().unwrap();
    assert_eq!(lo, IVec3::new(-100, 10, 0));
    assert_eq!(packed.parts.len(), 2, "chunks at x = 1 and x = 2");
    for (&(v, m), b) in voxels.iter().zip(&bytes) {
        assert_eq!(packed_voxel(&packed, v - lo), m);
        assert_eq!(structure::page_byte(&packed.structure, v - lo), b.0);
    }
    let id = w
        .add_object(&packed, ObjectState::at(DVec3::new(0.0, 8.0, 0.0), lo))
        .unwrap();
    assert_eq!(w.objects.part_count(), 2);
    let o = w.objects.get(id).unwrap();
    assert_eq!(o.shape.voxel_count as usize, voxels.len());
    assert_eq!(o.shape.local_max, IVec3::new(192, 48, 8));
    assert!(o.shape.samples.len() > MAX_SURFACE_SAMPLES);
    for &(v, m) in voxels.iter().step_by(97) {
        assert_eq!(w.object_voxel(id, v - lo), m);
    }
    let (back, _) = w.pack_object(id).unwrap();
    assert_eq!(back, packed);
    // Removing it frees every chunk.
    let used = w.chunks.used();
    w.remove_object(id);
    assert_eq!(w.chunks.used(), used - 3);
    assert_eq!(w.objects.part_count(), 0);
}

#[test]
fn large_objects_round_trip_through_saves_and_recordings() {
    let mut w = world();
    let (voxels, bytes) = ell(IVec3::new(-100, 10, 0));
    let (packed, lo) = pack_voxels(&voxels, &bytes, |m| m != 0).unwrap().unwrap();
    w.add_object(&packed, ObjectState::at(DVec3::new(0.0, 8.0, 0.0), lo))
        .unwrap();
    let dir = std::env::temp_dir().join(format!("lithium-large-{}", std::process::id()));
    let path = dir.join("w.lith");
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
    let mut w2 = crate::testutil::world(w.config.clone());
    w2.load_edits(&path).unwrap();
    std::fs::remove_dir_all(&dir).ok();
    let id2 = w2.objects.ids()[0];
    assert_eq!(w2.pack_object(id2).unwrap().0, packed);
    assert_eq!(w2.state_hash(), w.state_hash());
    // A spawn of it through the recording codec.
    let spawn = CommandKind::Spawn(SpawnCommand {
        serial: 77,
        shape: SpawnShape::Voxels(Box::new(packed.clone())),
        state: FixedState::from_state(&ObjectState::at(DVec3::ONE, lo)),
    });
    let rec = crate::command::codec::Recording {
        commands: vec![(3, crate::command::Command::local(spawn.clone()))],
        ..Default::default()
    };
    let p = std::env::temp_dir().join(format!("lithium-large-{}.rec", std::process::id()));
    rec.save(&p).unwrap();
    let back = crate::command::codec::Recording::load(&p).unwrap();
    std::fs::remove_file(&p).ok();
    assert_eq!(back.commands[0].1.kind, spawn);
}

#[test]
fn rays_hit_every_chunk_of_a_large_object() {
    let mut w = world();
    let (voxels, bytes) = ell(IVec3::new(-100, 10, 0));
    let (packed, lo) = pack_voxels(&voxels, &bytes, |m| m != 0).unwrap().unwrap();
    // At rest where its voxels were (object voxel 0 at `lo`).
    let shape = measure(&packed, &w.materials).unwrap();
    let pos = (lo.as_dvec3() + shape.com.as_dvec3()) / 16.0;
    let id = w.add_object(&packed, ObjectState::at(pos, lo)).unwrap();
    let serial = w.objects.get(id).unwrap().serial;
    // Down onto the long arm at x = 10 m from its start: the third chunk.
    for x in [12, 70, 150, 190] {
        let target = lo + IVec3::new(x, 4, 4);
        let from = (target.as_dvec3() + 0.5) / 16.0 + DVec3::Y * 5.0;
        let r = crate::Ray::from_world(from, Vec3::NEG_Y);
        let h = w
            .trace_objects(r, 0.0, 100.0)
            .hit
            .unwrap_or_else(|| panic!("x {x}"));
        assert_eq!(h.object, Some(serial));
        assert_eq!(h.voxel, lo + IVec3::new(x, 7, 4), "x {x}");
    }
    // Up the short arm.
    let target = lo + IVec3::new(4, 40, 4);
    let from = (target.as_dvec3() + 0.5) / 16.0 + DVec3::X * 5.0;
    let h = w
        .trace_objects(crate::Ray::from_world(from, Vec3::NEG_X), 0.0, 100.0)
        .hit
        .unwrap();
    assert_eq!(h.voxel, lo + IVec3::new(7, 40, 4));
}

#[test]
fn a_12_m_object_falls_collides_and_stamps() {
    let mut w = world();
    let (voxels, bytes) = ell(IVec3::new(-100, 60, -4));
    let (packed, lo) = pack_voxels(&voxels, &bytes, |m| m != 0).unwrap().unwrap();
    let shape = measure(&packed, &w.materials).unwrap();
    let pos = (lo.as_dvec3() + shape.com.as_dvec3()) / 16.0;
    let serial = w.allocate_object_serial();
    w.issue(CommandKind::Spawn(SpawnCommand {
        serial,
        shape: SpawnShape::Voxels(Box::new(packed)),
        state: FixedState::from_state(&ObjectState::at(pos, lo)),
    }))
    .unwrap();
    let mut s = crate::Session::new(PhysicsSettings::default());
    // It falls about 3.75 m onto the stone and lies there.
    s.simulate(&mut w, 2.5);
    let id = w.objects.find(serial).expect("still an object");
    let o = w.objects.get(id).unwrap();
    let (lo_m, _) = o.world_bounds(DVec3::ZERO);
    assert!(lo_m.y > -0.2 && lo_m.y < 0.3, "rests on the ground: {lo_m}");
    // Asleep for 5 s, it is stamped back: every voxel, but for the
    // nearest-voxel resampling of a turned stamp and voxels in the stone.
    s.simulate(&mut w, 8.0);
    assert!(w.objects.find(serial).is_none(), "stamped");
    let mut wood = 0;
    for z in -128..128 {
        for y in -2..64 {
            for x in -128..128 {
                if w.get_voxel(0, IVec3::new(x, y, z)) == WOOD {
                    wood += 1;
                    assert!(w.structure(IVec3::new(x, y, z)).grain() != 0);
                }
            }
        }
    }
    let n = voxels.len() as i32;
    assert!(
        (wood - n).abs() <= n / 10,
        "{wood} wood voxels stamped of {n}"
    );
}

/// Two large objects and balls dropped on them give the same states on
/// one thread and on four.
#[test]
fn large_objects_step_alike_on_one_and_many_threads() {
    let run_on = |threads: usize| {
        let pool = rayon::ThreadPoolBuilder::new()
            .num_threads(threads)
            .build()
            .unwrap();
        let mut w = world();
        for (i, at) in [IVec3::new(-100, 40, -40), IVec3::new(-90, 80, 20)]
            .into_iter()
            .enumerate()
        {
            let (voxels, bytes) = ell(at);
            let (packed, lo) = pack_voxels(&voxels, &bytes, |m| m != 0).unwrap().unwrap();
            let shape = measure(&packed, &w.materials).unwrap();
            let mut s = ObjectState::at((lo.as_dvec3() + shape.com.as_dvec3()) / 16.0, lo);
            s.angular_velocity = Vec3::new(0.2, 0.0, 0.3 * i as f32);
            w.add_object(&packed, s).unwrap();
        }
        for k in 0..24 {
            let at = DVec3::new(-5.0 + 0.45 * k as f64, 7.0 + 0.1 * k as f64, 0.5);
            w.add_object(&solid_sphere(0.15, STONE), ObjectState::at(at, IVec3::ZERO))
                .unwrap();
        }
        let mut s = crate::Session::new(PhysicsSettings {
            stamp_after: None,
            ..Default::default()
        });
        pool.install(|| s.simulate(&mut w, 2.0));
        let mut out: Vec<_> = w
            .objects
            .iter()
            .map(|(_, o)| (o.serial, o.state, o.sleeping))
            .collect();
        out.sort_by_key(|o| o.0);
        out
    };
    let one = run_on(1);
    assert_eq!(one, run_on(4));
}
